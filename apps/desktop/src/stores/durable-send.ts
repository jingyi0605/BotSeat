import {
  createContext,
  createElement,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { BotSeatApiError, type WorkspaceApi } from "../lib/api-client";
import { createUuidV4, validateAttachmentBatch } from "../lib/attachments";
import type { HostBridge } from "../lib/host-bridge";
import type {
  ChatMessage,
  DurableSendEntry,
  DurableSendJournal,
  ReplyQuoteSnapshot,
  StagedAttachmentRef,
} from "../lib/types";

export interface LocalIncomingAttachmentFile {
  kind?: "local";
  name: string;
  mimeType: string;
  bytes: Uint8Array;
}

export interface PreuploadedIncomingAttachmentFile {
  kind: "preuploaded";
  name: string;
  mimeType: string;
  byteSize: number;
  uploadedAssetSha256: string;
  sourceLabel?: string;
}

export type IncomingAttachmentFile =
  | LocalIncomingAttachmentFile
  | PreuploadedIncomingAttachmentFile;

export function getIncomingAttachmentByteSize(file: IncomingAttachmentFile): number {
  return file.kind === "preuploaded" ? file.byteSize : file.bytes.byteLength;
}

function isStagedAttachmentRef(att: StagedAttachmentRef): att is StagedAttachmentRef & { stagingId: string } {
  return att.storageKind !== "preuploaded" && typeof att.stagingId === "string" && att.stagingId.length > 0;
}

export interface EnqueueSendParams {
  channelId: string;
  content: string;
  replyToId?: string | null;
  replyPreview?: ReplyQuoteSnapshot | null;
  delegationRecipientId?: string;
  attachments?: IncomingAttachmentFile[];
  nonce?: string;
}

export interface EnqueuePreStagedParams {
  channelId: string;
  content: string;
  nonce: string;
  stagedAttachments: StagedAttachmentRef[];
  replyToId?: string | null;
  replyPreview?: ReplyQuoteSnapshot | null;
  delegationRecipientId?: string;
}

export interface DurableSendSchedulerOptions {
  scope: string;
  api: WorkspaceApi;
  bridge: HostBridge;
  onDelivered?: (message: ChatMessage, entry: DurableSendEntry) => void;
  onQueueChange?: (items: DurableSendEntry[]) => void;
  baseBackoffMs?: number;
  maxBackoffMs?: number;
}

function isPermanentHttpError(err: unknown): boolean {
  if (err instanceof BotSeatApiError) {
    // 401 (expired token), 408 (timeout), and 429 (rate limit) are recoverable
    return (
      err.status >= 400 &&
      err.status < 500 &&
      err.status !== 401 &&
      err.status !== 408 &&
      err.status !== 429
    );
  }
  return false;
}

/**
 * Dual-slot durable send scheduler (Spec 012 Task 3.2):
 * - Scoped per account (`scopeHash`) so Staging and orphan pruning never touch another account.
 * - Preserves strict per-channel FIFO ordering (head-of-line failure pauses subsequent sends
 *   for that channel until recovered).
 * - Distinguishes permanent 4xx errors from retryable network/5xx errors with exponential backoff.
 * - Tracks a `dirty` rescan flag so items enqueued mid-flush are never starved.
 * - Never prunes Staging files when journal read throws.
 */
export class DurableSendScheduler {
  private readonly scope: string;
  private readonly api: WorkspaceApi;
  private readonly bridge: HostBridge;
  private readonly onDelivered?: (message: ChatMessage, entry: DurableSendEntry) => void;
  private readonly onQueueChange?: (items: DurableSendEntry[]) => void;
  private readonly baseBackoffMs: number;
  private readonly maxBackoffMs: number;

  private items: DurableSendEntry[] = [];
  private flushPromise: Promise<void> | null = null;
  private dirty = false;
  private forceRescan = false;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private restorePromise: Promise<DurableSendEntry[]> | null = null;
  private disposed = false;

  constructor(options: DurableSendSchedulerOptions) {
    this.scope = options.scope;
    this.api = options.api;
    this.bridge = options.bridge;
    this.onDelivered = options.onDelivered;
    this.onQueueChange = options.onQueueChange;
    this.baseBackoffMs = options.baseBackoffMs ?? 1_000;
    this.maxBackoffMs = options.maxBackoffMs ?? 30_000;
  }

  getItems(): DurableSendEntry[] {
    return this.items.map((item) => ({
      ...item,
      attachments: item.attachments.map((a) => ({ ...a })),
    }));
  }

  private emitChange() {
    this.onQueueChange?.(this.getItems());
  }

  private async persist(): Promise<void> {
    if (this.disposed) return;
    const journal: DurableSendJournal = {
      version: 1,
      items: this.items,
    };
    await this.bridge.durableSendWrite(this.scope, journal);
  }

  /**
   * Restores persisted unconfirmed messages after startup / crash recovery.
   * Only prunes unreferenced Staging files for this scope when journal read succeeds.
   */
  async restoreAndFlush(): Promise<DurableSendEntry[]> {
    const task = this.runRestoreAndFlush();
    this.restorePromise = task;
    try {
      return await task;
    } finally {
      if (this.restorePromise === task) {
        this.restorePromise = null;
      }
    }
  }

  private async runRestoreAndFlush(): Promise<DurableSendEntry[]> {
    let readSucceeded = false;
    try {
      const restored = await this.bridge.durableSendRead(this.scope);
      readSucceeded = true;
      if (restored && Array.isArray(restored.items)) {
        this.items = restored.items.map((item) => ({
          ...item,
          status: item.status === "permanent_error" ? "permanent_error" : "queued",
          nextAttemptAt: 0,
        }));
      } else {
        this.items = [];
      }
    } catch {
      // Never prune Staging on read failure; preserve on-disk files safely
      readSucceeded = false;
    }

    if (readSucceeded) {
      const referencedIds = this.items.flatMap((it) =>
        it.attachments.filter(isStagedAttachmentRef).map((a) => a.stagingId),
      );
      await this.bridge.durableSendPruneOrphans(this.scope, referencedIds).catch(() => 0);
    }

    this.emitChange();
    if (this.items.length > 0) {
      await this.flush(true);
    }
    return this.getItems();
  }

  /**
   * Validates attachments (<=20, <=25 MiB file/image, <=200 MiB video), stages bytes
   * atomically under this account scope, persists journal before mutating memory,
   * and triggers FIFO delivery respecting backoff.
   */
  async enqueue(params: EnqueueSendParams): Promise<DurableSendEntry> {
    if (this.restorePromise) {
      await this.restorePromise;
    }
    const incoming = params.attachments ?? [];
    const validation = validateAttachmentBatch(
      0,
      incoming.map((f) => ({
        name: f.name,
        size: getIncomingAttachmentByteSize(f),
        type: f.mimeType,
      })),
    );
    if (!validation.ok) {
      const first = validation.errors[0];
      throw new Error(first?.code ?? "ATTACHMENT_INVALID");
    }

    const stagedRefs: StagedAttachmentRef[] = [];
    try {
      for (const file of incoming) {
        if (file.kind === "preuploaded") {
          stagedRefs.push({
            storageKind: "preuploaded",
            name: file.name,
            mimeType: file.mimeType,
            byteSize: file.byteSize,
            sha256: file.uploadedAssetSha256,
            uploadedAssetSha256: file.uploadedAssetSha256,
          });
        } else {
          const stagingId = createUuidV4();
          const meta = await this.bridge.durableSendStageFile(this.scope, stagingId, file.bytes);
          stagedRefs.push({
            storageKind: "staged",
            stagingId: meta.stagingId,
            name: file.name,
            mimeType: file.mimeType,
            byteSize: meta.byteSize,
            sha256: meta.sha256,
          });
        }
      }
    } catch (err) {
      for (const partial of stagedRefs) {
        if (isStagedAttachmentRef(partial)) {
          await this.bridge.durableSendDiscardStaged(this.scope, partial.stagingId).catch(() => {});
        }
      }
      throw err;
    }

    const entry: DurableSendEntry = {
      nonce: params.nonce ?? `msg-${createUuidV4()}`,
      channelId: params.channelId,
      content: params.content,
      ...(params.delegationRecipientId && { delegationRecipientId: params.delegationRecipientId }),
      replyToId: params.replyToId ?? null,
      replyPreview: params.replyToId ? (params.replyPreview ?? null) : null,
      attachments: stagedRefs,
      status: "queued",
      retryCount: 0,
      nextAttemptAt: 0,
      createdAt: new Date().toISOString(),
      lastError: null,
    };

    if (!this.items.some((existing) => existing.nonce === entry.nonce)) {
      const candidateItems = [...this.items, entry];
      try {
        await this.bridge.durableSendWrite(this.scope, { version: 1, items: candidateItems });
      } catch (err) {
        // Roll back staged files so failed persist leaves no duplicate in memory
        for (const att of stagedRefs) {
          if (isStagedAttachmentRef(att)) {
            await this.bridge.durableSendDiscardStaged(this.scope, att.stagingId).catch(() => {});
          }
        }
        throw err;
      }
      this.items = candidateItems;
      this.emitChange();
    }

    // Trigger delivery in the background without blocking callers on network round-trips;
    // do NOT override existing backoff for earlier failed head-of-line items.
    void this.flush(false);
    return entry;
  }

  /**
   * Enqueues a message whose attachments were already written into Rust host Staging
   * by an isolated overlay (`ScreenBot` or `BotDock`), avoiding duplicate WebView IPC copies.
   */
  async enqueueStaged(params: EnqueuePreStagedParams): Promise<DurableSendEntry> {
    if (this.restorePromise) {
      await this.restorePromise;
    }

    const entry: DurableSendEntry = {
      nonce: params.nonce,
      channelId: params.channelId,
      content: params.content,
      ...(params.delegationRecipientId && { delegationRecipientId: params.delegationRecipientId }),
      replyToId: params.replyToId ?? null,
      replyPreview: params.replyToId ? (params.replyPreview ?? null) : null,
      attachments: params.stagedAttachments.map((a) => ({ ...a })),
      status: "queued",
      retryCount: 0,
      nextAttemptAt: 0,
      createdAt: new Date().toISOString(),
      lastError: null,
    };

    if (!this.items.some((existing) => existing.nonce === entry.nonce)) {
      const candidateItems = [...this.items, entry];
      await this.bridge.durableSendWrite(this.scope, { version: 1, items: candidateItems });
      this.items = candidateItems;
      this.emitChange();
    }

    void this.flush(false);
    return entry;
  }

  async discard(nonce: string): Promise<void> {
    const target = this.items.find((i) => i.nonce === nonce);
    if (!target) return;
    this.items = this.items.filter((i) => i.nonce !== nonce);
    await this.persist();
    for (const att of target.attachments) {
      if (isStagedAttachmentRef(att)) {
        await this.bridge.durableSendDiscardStaged(this.scope, att.stagingId).catch(() => {});
      }
    }
    this.emitChange();
    void this.flush(false);
  }

  async discardChannel(channelId: string): Promise<void> {
    const targets = this.items.filter((i) => i.channelId === channelId);
    if (targets.length === 0) return;
    this.items = this.items.filter((i) => i.channelId !== channelId);
    await this.persist();
    for (const target of targets) {
      for (const att of target.attachments) {
        if (isStagedAttachmentRef(att)) {
          await this.bridge.durableSendDiscardStaged(this.scope, att.stagingId).catch(() => {});
        }
      }
    }
    this.emitChange();
    void this.flush(false);
  }

  async retryNow(nonce?: string): Promise<void> {
    this.items = this.items.map((item) =>
      !nonce || item.nonce === nonce
        ? { ...item, status: "queued", nextAttemptAt: 0, lastError: null }
        : item,
    );
    this.emitChange();
    await this.flush(true);
  }

  /**
   * Attempts to upload staged attachments and deliver due queued entries in strict
   * per-channel FIFO order. Uses a `dirty` flag so concurrent enqueues never lose wakeups.
   */
  async flush(force = false): Promise<void> {
    if (this.disposed) return;
    if (this.flushPromise) {
      this.dirty = true;
      if (force) this.forceRescan = true;
      return this.flushPromise;
    }
    const task = this.runFlush(force);
    this.flushPromise = task;
    try {
      await task;
    } finally {
      if (this.flushPromise === task) {
        this.flushPromise = null;
      }
    }
  }

  private async runFlush(force: boolean): Promise<void> {
    let runForce = force;
    do {
      this.dirty = false;
      const now = Date.now();
      let earliestNextRetry = Number.POSITIVE_INFINITY;
      const blockedChannels = new Set<string>();

      for (const entry of [...this.items]) {
        if (this.disposed) break;
        if (blockedChannels.has(entry.channelId)) {
          continue;
        }
        if (entry.status === "permanent_error") {
          blockedChannels.add(entry.channelId);
          continue;
        }
        if (!runForce && entry.nextAttemptAt > now) {
          blockedChannels.add(entry.channelId);
          earliestNextRetry = Math.min(earliestNextRetry, entry.nextAttemptAt);
          continue;
        }

        try {
          // Step 1: Upload any staged attachments not yet uploaded (keyed by backend `sha256`)
          if (entry.attachments.some((a) => !a.uploadedAssetSha256 && isStagedAttachmentRef(a))) {
            entry.status = "uploading";
            this.emitChange();
            for (const att of entry.attachments) {
              if (att.uploadedAssetSha256 || !isStagedAttachmentRef(att)) continue;
              const rawBytes = await this.bridge.durableSendReadStaged(this.scope, att.stagingId);
              const uploaded = await this.api.uploadAsset(att.name, att.mimeType, rawBytes);
              att.uploadedAssetSha256 = uploaded.sha256;
            }
            await this.persist();
          }

          // Step 2: Send message with idempotent `clientId` + attachment descriptors
          entry.status = "sending";
          this.emitChange();

          const delivered = await this.api.sendChannelMessage(
            entry.channelId,
            entry.content,
            entry.replyToId ?? null,
            {
              clientId: entry.nonce,
              ...(entry.delegationRecipientId && { delegationRecipientId: entry.delegationRecipientId }),
              replyPreview: entry.replyPreview ?? null,
              attachments: entry.attachments
                .filter((a) => Boolean(a.uploadedAssetSha256))
                .map((a) => ({
                  sha256: a.uploadedAssetSha256!,
                  fileName: a.name,
                  mimeType: a.mimeType,
                  byteSize: a.byteSize,
                })),
            },
          );

          // Step 3: Remove from durable journal and clean up staged files
          this.items = this.items.filter((i) => i.nonce !== entry.nonce);
          await this.persist();
          for (const att of entry.attachments) {
            if (isStagedAttachmentRef(att)) {
              await this.bridge.durableSendDiscardStaged(this.scope, att.stagingId).catch(() => {});
            }
          }
          this.emitChange();
          this.onDelivered?.(delivered, entry);
        } catch (err) {
          blockedChannels.add(entry.channelId);
          entry.lastError = err instanceof Error ? err.message : String(err);

          if (isPermanentHttpError(err)) {
            entry.status = "permanent_error";
          } else {
            entry.retryCount += 1;
            entry.status = "failed";
            const delay = Math.min(
              this.baseBackoffMs * 2 ** Math.min(entry.retryCount - 1, 5),
              this.maxBackoffMs,
            );
            entry.nextAttemptAt = Date.now() + delay;
            earliestNextRetry = Math.min(earliestNextRetry, entry.nextAttemptAt);
          }
          await this.persist();
          this.emitChange();
        }
      }

      if (!this.disposed && Number.isFinite(earliestNextRetry)) {
        const waitMs = Math.max(100, earliestNextRetry - Date.now());
        if (this.retryTimer) clearTimeout(this.retryTimer);
        this.retryTimer = setTimeout(() => {
          void this.flush(false);
        }, waitMs);
      }

      runForce = this.forceRescan;
      this.forceRescan = false;
    } while (!this.disposed && this.dirty);
  }

  dispose(): void {
    this.disposed = true;
    if (this.retryTimer) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
  }
}

export interface DurableSendContextValue {
  items: DurableSendEntry[];
  enqueue: (params: EnqueueSendParams) => Promise<DurableSendEntry>;
  enqueueStaged: (params: EnqueuePreStagedParams) => Promise<DurableSendEntry>;
  retryNow: (nonce?: string) => Promise<void>;
  discard: (nonce: string) => Promise<void>;
  discardChannel: (channelId: string) => Promise<void>;
  subscribeDelivered: (listener: (msg: ChatMessage) => void) => () => void;
}

const DurableSendContext = createContext<DurableSendContextValue | null>(null);

export interface DurableSendProviderProps {
  scope: string;
  api: WorkspaceApi | null;
  bridge: HostBridge;
  clearedChannelSeq?: Record<string, number>;
  children: ReactNode;
}

/**
 * Workspace-level singleton provider so offline queuing, exponential backoff,
 * and `window.online` recovery continue running even when the user navigates
 * away from ChatView.
 */
export function DurableSendProvider({
  scope,
  api,
  bridge,
  clearedChannelSeq,
  children,
}: DurableSendProviderProps) {
  const [items, setItems] = useState<DurableSendEntry[]>([]);
  const schedulerRef = useRef<DurableSendScheduler | null>(null);
  const deliveredListenersRef = useRef(new Set<(msg: ChatMessage) => void>());
  const lastClearedSeqRef = useRef<Record<string, number>>({});

  useEffect(() => {
    if (!clearedChannelSeq) return;
    const prev = lastClearedSeqRef.current;
    for (const [channelId, seq] of Object.entries(clearedChannelSeq)) {
      if (seq > (prev[channelId] ?? 0)) {
        prev[channelId] = seq;
        void schedulerRef.current?.discardChannel(channelId);
      }
    }
  }, [clearedChannelSeq]);

  useEffect(() => {
    schedulerRef.current?.dispose();
    schedulerRef.current = null;
    setItems([]);

    if (!api) return;
    const scheduler = new DurableSendScheduler({
      scope,
      api,
      bridge,
      onQueueChange: setItems,
      onDelivered: (msg) => {
        for (const listener of deliveredListenersRef.current) {
          listener(msg);
        }
      },
    });
    schedulerRef.current = scheduler;
    void scheduler.restoreAndFlush();

    const onOnline = () => {
      void scheduler.flush(true);
    };
    window.addEventListener("online", onOnline);
    return () => {
      window.removeEventListener("online", onOnline);
      scheduler.dispose();
      if (schedulerRef.current === scheduler) {
        schedulerRef.current = null;
      }
    };
  }, [api, scope, bridge]);

  const value = useMemo<DurableSendContextValue>(
    () => ({
      items,
      enqueue: async (params) => {
        if (!schedulerRef.current) {
          throw new Error("DurableSendScheduler not initialized");
        }
        return schedulerRef.current.enqueue(params);
      },
      enqueueStaged: async (params) => {
        if (!schedulerRef.current) {
          throw new Error("DurableSendScheduler not initialized");
        }
        return schedulerRef.current.enqueueStaged(params);
      },
      retryNow: async (nonce) => {
        await schedulerRef.current?.retryNow(nonce);
      },
      discard: async (nonce) => {
        await schedulerRef.current?.discard(nonce);
      },
      discardChannel: async (channelId) => {
        await schedulerRef.current?.discardChannel(channelId);
      },
      subscribeDelivered: (listener) => {
        deliveredListenersRef.current.add(listener);
        return () => {
          deliveredListenersRef.current.delete(listener);
        };
      },
    }),
    [items],
  );

  return createElement(DurableSendContext.Provider, { value }, children);
}

export function useDurableSend(): DurableSendContextValue | null {
  return useContext(DurableSendContext);
}
