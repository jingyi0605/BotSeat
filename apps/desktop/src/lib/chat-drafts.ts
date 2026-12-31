import { createUuidV4 } from "./attachments";
import type { HostBridge } from "./host-bridge";
import type { ChatMessage } from "./types";
import type { IncomingAttachmentFile } from "../stores/durable-send";

const CHAT_DRAFTS_STORAGE_PREFIX = "botseat:chat-drafts:v1:";
const HOST_SYNC_DEBOUNCE_MS = 150;

export interface ChatDraftReply {
  id: string;
  channelId: string;
  senderKind: ChatMessage["senderKind"];
  senderBotId?: string | null;
  senderName: string;
  content: string;
  createdAt: string;
}

export type ChatDraftAttachmentMeta =
  | {
      kind: "local";
      id: string;
      name: string;
      mimeType: string;
      byteSize: number;
    }
  | {
      kind: "preuploaded";
      name: string;
      mimeType: string;
      byteSize: number;
      uploadedAssetSha256: string;
      sourceLabel?: string;
    };

export interface DraftColleague {
  userId: string;
  displayName: string;
  description: string;
}

export function canStartColleague(textBeforeHash: string): boolean {
  return !textBeforeHash || /[\s\p{Script=Han}，。！？、（(：]$/u.test(textBeforeHash);
}

// An edited or removed name must never silently keep the previous recipient ID.
export function intactColleague(text: string, value: unknown): DraftColleague | undefined {
  const entry = value as Partial<DraftColleague> | null;
  if (!entry || typeof entry.userId !== "string" || !entry.userId ||
      typeof entry.displayName !== "string" || !entry.displayName ||
      typeof entry.description !== "string") return;
  const token = "#" + entry.displayName;
  const start = text.indexOf(token);
  if (start < 0 || !canStartColleague(text.slice(0, start)) || text.indexOf(token, start + 1) >= 0) return;
  const after = text.slice(start + token.length);
  if (after && !/^[\s\p{P}]/u.test(after)) return;
  return { userId: entry.userId, displayName: entry.displayName, description: entry.description };
}

export interface ChatDraftRecord {
  colleague?: DraftColleague;
  text: string;
  replyTo?: ChatDraftReply | null;
  attachments?: ChatDraftAttachmentMeta[];
  updatedAt: number;
}

export type ChatDraftMap = Record<string, ChatDraftRecord>;

const memoryDraftsByScope = new Map<string, ChatDraftMap>();
const memoryAttachmentsByTarget = new Map<string, IncomingAttachmentFile[]>();
const attachmentRevisionsByTarget = new Map<string, number>();
const localBytesIdMap = new WeakMap<Uint8Array, string>();
const inFlightAttachmentOps = new Set<Promise<void>>();
const dirtyKeysByScope = new Map<string, Set<string>>();
const hostWriteTimers = new Map<string, ReturnType<typeof setTimeout>>();
const pendingHostWrite = new Map<string, { bridge: HostBridge; scope: string }>();
const hydratedScopes = new WeakMap<HostBridge, Set<string>>();

/**
 * Computes the isolation key for a conversation draft within an auth scope:
 * - Primary 1:1 bot conversations (`bot_dm`) isolate strictly by `bot:<botId>` (preserving legacy drafts).
 * - Temporary sessions (`bot_side_chat`), group conversations, and standalone channels isolate by `channel:<channelId>`.
 */
export function resolveChatDraftKey(params: {
  channelId: string | null;
  channelKind?: string | null;
  defaultBotId?: string | null;
}): string | null {
  const botId = params.defaultBotId?.trim();
  const channelId = params.channelId?.trim();
  if (params.channelKind === "bot_side_chat" || params.channelKind === "group") {
    return channelId ? `channel:${channelId}` : null;
  }
  if (botId) {
    return `bot:${botId}`;
  }
  if (channelId) {
    return `channel:${channelId}`;
  }
  return null;
}

/**
 * Computes the isolated draft key for a parallel task's targeted instruction composer (`task:<taskId>`).
 */
export function resolveTaskDraftKey(taskId: string | null | undefined): string | null {
  const trimmed = taskId?.trim();
  return trimmed ? `task:${trimmed}` : null;
}

export function toChatDraftReply(msg: ChatMessage | ChatDraftReply | null | undefined): ChatDraftReply | null {
  if (!msg) return null;
  const id = typeof msg.id === "string" ? msg.id : "";
  const channelId = typeof msg.channelId === "string" ? msg.channelId : "";
  if (!id || !channelId) return null;
  return {
    id,
    channelId,
    senderKind:
      msg.senderKind === "user" || msg.senderKind === "bot" || msg.senderKind === "system"
        ? msg.senderKind
        : "bot",
    senderBotId: typeof msg.senderBotId === "string" ? msg.senderBotId : null,
    senderName: typeof msg.senderName === "string" ? msg.senderName : "",
    content: typeof msg.content === "string" ? msg.content : "",
    createdAt: typeof msg.createdAt === "string" ? msg.createdAt : "",
  };
}

function getStorage(): Storage | null {
  if (typeof window === "undefined") return null;
  try {
    const storage = window.localStorage;
    if (
      storage &&
      typeof storage.getItem === "function" &&
      typeof storage.setItem === "function" &&
      typeof storage.removeItem === "function"
    ) {
      return storage;
    }
  } catch {
    // Storage access blocked (e.g., private browsing).
  }
  return null;
}

function storageKeyForScope(authScope: string): string {
  return `${CHAT_DRAFTS_STORAGE_PREFIX}${authScope}`;
}

function attachmentTargetKey(authScope: string, draftKey: string): string {
  return `${authScope}\0${draftKey}`;
}

function bumpAttachmentRevision(target: string): number {
  const next = (attachmentRevisionsByTarget.get(target) ?? 0) + 1;
  attachmentRevisionsByTarget.set(target, next);
  return next;
}

function trackAttachmentOp(promise: Promise<void>): void {
  const safe = promise.catch(() => {});
  inFlightAttachmentOps.add(safe);
  void safe.finally(() => {
    inFlightAttachmentOps.delete(safe);
  });
}

function normalizeAttachmentMeta(raw: unknown): ChatDraftAttachmentMeta | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  const name = typeof obj.name === "string" ? obj.name : "";
  const mimeType = typeof obj.mimeType === "string" && obj.mimeType ? obj.mimeType : "application/octet-stream";
  const byteSize = typeof obj.byteSize === "number" && Number.isFinite(obj.byteSize) && obj.byteSize >= 0 ? obj.byteSize : 0;
  if (!name) return null;

  if (obj.kind === "preuploaded") {
    const sha = typeof obj.uploadedAssetSha256 === "string" ? obj.uploadedAssetSha256 : "";
    if (!sha) return null;
    const sourceLabel = typeof obj.sourceLabel === "string" && obj.sourceLabel ? obj.sourceLabel : undefined;
    return {
      kind: "preuploaded",
      name,
      mimeType,
      byteSize,
      uploadedAssetSha256: sha,
      ...(sourceLabel ? { sourceLabel } : {}),
    };
  }
  if (obj.kind === "local") {
    const id = typeof obj.id === "string" ? obj.id.trim() : "";
    if (!id) return null;
    return {
      kind: "local",
      id,
      name,
      mimeType,
      byteSize,
    };
  }
  return null;
}

function normalizeDraftRecord(raw: unknown): ChatDraftRecord | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  const text = typeof obj.text === "string" ? obj.text : "";
  const colleague = intactColleague(text, obj.colleague);
  const replyTo = toChatDraftReply(obj.replyTo as ChatDraftReply | null | undefined);
  const attachments = Array.isArray(obj.attachments)
    ? obj.attachments
        .map((item) => normalizeAttachmentMeta(item))
        .filter((item): item is ChatDraftAttachmentMeta => item !== null)
    : [];
  if (!text && !replyTo && attachments.length === 0) return null;
  const updatedAt =
    typeof obj.updatedAt === "number" && Number.isFinite(obj.updatedAt) ? obj.updatedAt : 0;
  return {
    text,
    ...(colleague && { colleague }),
    ...(replyTo ? { replyTo } : {}),
    ...(attachments.length > 0 ? { attachments } : {}),
    updatedAt,
  };
}

function normalizeDraftMap(raw: unknown): ChatDraftMap {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const out: ChatDraftMap = {};
  for (const [key, value] of Object.entries(raw as Record<string, unknown>)) {
    if (!key) continue;
    const normalized = normalizeDraftRecord(value);
    if (normalized) {
      out[key] = normalized;
    }
  }
  return out;
}

function readScopeMap(authScope: string): ChatDraftMap {
  if (!authScope) return {};
  const storage = getStorage();
  if (storage) {
    try {
      const raw = storage.getItem(storageKeyForScope(authScope));
      if (raw) {
        const parsed = normalizeDraftMap(JSON.parse(raw));
        memoryDraftsByScope.set(authScope, parsed);
        return parsed;
      }
      if (memoryDraftsByScope.has(authScope)) {
        return memoryDraftsByScope.get(authScope) ?? {};
      }
      return {};
    } catch {
      // Fall through to in-memory mirror.
    }
  }
  return memoryDraftsByScope.get(authScope) ?? {};
}

function writeScopeMap(authScope: string, map: ChatDraftMap): void {
  if (!authScope) return;
  const clean = normalizeDraftMap(map);
  const isEmpty = Object.keys(clean).length === 0;
  if (isEmpty) {
    memoryDraftsByScope.delete(authScope);
  } else {
    memoryDraftsByScope.set(authScope, clean);
  }
  const storage = getStorage();
  if (storage) {
    try {
      const key = storageKeyForScope(authScope);
      if (isEmpty) {
        storage.removeItem(key);
      } else {
        storage.setItem(key, JSON.stringify(clean));
      }
    } catch {
      // Ignore quota / privacy mode errors; in-memory mirror still holds the draft.
    }
  }
}

function markKeyDirty(authScope: string, draftKey: string): void {
  let set = dirtyKeysByScope.get(authScope);
  if (!set) {
    set = new Set();
    dirtyKeysByScope.set(authScope, set);
  }
  set.add(draftKey);
}

function collectLocalAttachmentIds(map: ChatDraftMap): string[] {
  const ids: string[] = [];
  for (const record of Object.values(map)) {
    for (const att of record.attachments ?? []) {
      if (att.kind === "local") {
        ids.push(att.id);
      }
    }
  }
  return ids;
}

function scheduleHostSync(authScope: string, bridge?: HostBridge, immediate = false): void {
  if (!bridge?.writeChatDrafts || !authScope || authScope === "default") return;
  const existingTimer = hostWriteTimers.get(authScope);
  if (existingTimer !== undefined) {
    clearTimeout(existingTimer);
    hostWriteTimers.delete(authScope);
  }
  pendingHostWrite.set(authScope, { bridge, scope: authScope });
  if (immediate) {
    void flushChatDraftsToHost(authScope);
    return;
  }
  const timer = setTimeout(() => {
    hostWriteTimers.delete(authScope);
    void flushChatDraftsToHost(authScope);
  }, HOST_SYNC_DEBOUNCE_MS);
  hostWriteTimers.set(authScope, timer);
}

/** Immediately writes any pending debounced draft updates and awaits in-flight attachment writes. */
export async function flushChatDraftsToHost(authScope?: string): Promise<void> {
  const scopes = authScope ? [authScope] : Array.from(pendingHostWrite.keys());
  const hostTasks = scopes.map(async (scope) => {
    const timer = hostWriteTimers.get(scope);
    if (timer !== undefined) {
      clearTimeout(timer);
      hostWriteTimers.delete(scope);
    }
    const entry = pendingHostWrite.get(scope);
    if (!entry) return;
    pendingHostWrite.delete(scope);
    if (!entry.bridge.writeChatDrafts) return;
    try {
      await entry.bridge.writeChatDrafts(scope, readScopeMap(scope));
    } catch {
      // Local storage already holds the draft; ignore transient native IPC errors.
    }
  });
  await Promise.all([...hostTasks, ...Array.from(inFlightAttachmentOps)]);
}

/**
 * Hydrates persisted drafts from the native Tauri desktop host file store (when available)
 * and merges them into the scope map without overwriting keys edited in the current session.
 */
export async function hydrateChatDraftsFromHost(
  authScope: string,
  bridge?: HostBridge,
): Promise<boolean> {
  if (!authScope || authScope === "default" || !bridge?.readChatDrafts) return false;
  let seen = hydratedScopes.get(bridge);
  if (!seen) {
    seen = new Set();
    hydratedScopes.set(bridge, seen);
  }
  if (seen.has(authScope)) return false;

  try {
    const raw = await bridge.readChatDrafts(authScope);
    seen.add(authScope);
    const remote = normalizeDraftMap(raw);
    if (Object.keys(remote).length === 0) return false;

    const local = readScopeMap(authScope);
    const dirty = dirtyKeysByScope.get(authScope);
    let changed = false;
    const merged: ChatDraftMap = { ...local };

    for (const [key, remoteRec] of Object.entries(remote)) {
      if (dirty?.has(key)) continue;
      const localRec = merged[key];
      if (!localRec || remoteRec.updatedAt > localRec.updatedAt) {
        merged[key] = remoteRec;
        changed = true;
      }
    }

    if (changed) {
      writeScopeMap(authScope, merged);
    }
    if (bridge.pruneChatDraftAttachments) {
      trackAttachmentOp(
        bridge.pruneChatDraftAttachments(authScope, collectLocalAttachmentIds(merged)).then(() => {}),
      );
    }
    return changed;
  } catch {
    return false;
  }
}

export function readChatDraft(authScope: string, draftKey: string | null): ChatDraftRecord | null {
  if (!authScope || !draftKey) return null;
  const map = readScopeMap(authScope);
  return map[draftKey] ?? null;
}

export function writeChatDraft(
  authScope: string,
  draftKey: string | null,
  draft: { text: string; replyTo?: ChatMessage | ChatDraftReply | null; colleague?: DraftColleague | null },
  options?: { bridge?: HostBridge; immediate?: boolean },
): void {
  if (!authScope || !draftKey) return;
  const nextReply = toChatDraftReply(draft.replyTo);
  const currentMap = readScopeMap(authScope);
  const existingAttachments = currentMap[draftKey]?.attachments ?? [];
  // A rich-text edit explicitly clears the ID when the atom was replaced by plain text.
  const colleague = intactColleague(draft.text,
    draft.colleague === undefined ? currentMap[draftKey]?.colleague : draft.colleague);
  const nextMap: ChatDraftMap = { ...currentMap };

  if (!draft.text && !nextReply && existingAttachments.length === 0) {
    if (!(draftKey in nextMap)) return;
    delete nextMap[draftKey];
  } else {
    nextMap[draftKey] = {
      text: draft.text,
      ...(colleague && { colleague }),
      ...(nextReply ? { replyTo: nextReply } : {}),
      ...(existingAttachments.length > 0 ? { attachments: existingAttachments } : {}),
      updatedAt: Date.now(),
    };
  }

  markKeyDirty(authScope, draftKey);
  writeScopeMap(authScope, nextMap);
  scheduleHostSync(authScope, options?.bridge, options?.immediate === true);
}

export function clearChatDraft(
  authScope: string,
  draftKey: string | null,
  options?: { bridge?: HostBridge },
): void {
  if (!authScope || !draftKey) return;
  const target = attachmentTargetKey(authScope, draftKey);
  bumpAttachmentRevision(target);
  memoryAttachmentsByTarget.delete(target);

  const currentMap = readScopeMap(authScope);
  const existingAttachments = currentMap[draftKey]?.attachments ?? [];
  const bridge = options?.bridge;
  if (bridge?.deleteChatDraftAttachment) {
    for (const att of existingAttachments) {
      if (att.kind === "local") {
        trackAttachmentOp(bridge.deleteChatDraftAttachment(authScope, att.id));
      }
    }
  }

  if (draftKey in currentMap) {
    const nextMap: ChatDraftMap = { ...currentMap };
    delete nextMap[draftKey];
    markKeyDirty(authScope, draftKey);
    writeScopeMap(authScope, nextMap);
    scheduleHostSync(authScope, bridge, true);
  }
}

export function readChatDraftAttachments(
  authScope: string,
  draftKey: string | null,
): IncomingAttachmentFile[] {
  if (!authScope || !draftKey) return [];
  const target = attachmentTargetKey(authScope, draftKey);
  const cached = memoryAttachmentsByTarget.get(target);
  if (cached) return cached;

  const metaList = readChatDraft(authScope, draftKey)?.attachments ?? [];
  if (metaList.length === 0) return [];
  if (metaList.every((item) => item.kind === "preuploaded")) {
    const restored: IncomingAttachmentFile[] = metaList.map((item) => ({
      kind: "preuploaded",
      name: item.name,
      mimeType: item.mimeType,
      byteSize: item.byteSize,
      uploadedAssetSha256: item.uploadedAssetSha256,
      ...(item.sourceLabel ? { sourceLabel: item.sourceLabel } : {}),
    }));
    memoryAttachmentsByTarget.set(target, restored);
    return restored;
  }
  return [];
}

export function hasUnloadedChatDraftAttachments(
  authScope: string,
  draftKey: string | null,
): boolean {
  if (!authScope || !draftKey) return false;
  const target = attachmentTargetKey(authScope, draftKey);
  if (memoryAttachmentsByTarget.has(target)) return false;
  const metaList = readChatDraft(authScope, draftKey)?.attachments ?? [];
  return metaList.some((item) => item.kind === "local");
}

export function writeChatDraftAttachments(
  authScope: string,
  draftKey: string | null,
  files: IncomingAttachmentFile[],
  options?: { bridge?: HostBridge },
): void {
  if (!authScope || !draftKey) return;
  const target = attachmentTargetKey(authScope, draftKey);
  bumpAttachmentRevision(target);

  if (files.length === 0) {
    memoryAttachmentsByTarget.delete(target);
  } else {
    memoryAttachmentsByTarget.set(target, files);
  }

  const currentMap = readScopeMap(authScope);
  const existingRecord = currentMap[draftKey];
  const prevLocalIds = new Set(
    (existingRecord?.attachments ?? [])
      .filter((item): item is Extract<ChatDraftAttachmentMeta, { kind: "local" }> => item.kind === "local")
      .map((item) => item.id),
  );

  const bridge = options?.bridge;
  const nextMeta: ChatDraftAttachmentMeta[] = [];
  const nextLocalIds = new Set<string>();

  for (const file of files) {
    if (file.kind === "preuploaded") {
      nextMeta.push({
        kind: "preuploaded",
        name: file.name,
        mimeType: file.mimeType,
        byteSize: file.byteSize,
        uploadedAssetSha256: file.uploadedAssetSha256,
        ...(file.sourceLabel ? { sourceLabel: file.sourceLabel } : {}),
      });
    } else {
      let id = localBytesIdMap.get(file.bytes);
      const isNewId = !id || !prevLocalIds.has(id);
      if (!id) {
        id = createUuidV4();
        localBytesIdMap.set(file.bytes, id);
      }
      nextLocalIds.add(id);
      nextMeta.push({
        kind: "local",
        id,
        name: file.name,
        mimeType: file.mimeType,
        byteSize: file.bytes.byteLength,
      });
      if (isNewId && bridge?.writeChatDraftAttachment) {
        trackAttachmentOp(bridge.writeChatDraftAttachment(authScope, id, file.bytes));
      }
    }
  }

  if (bridge?.deleteChatDraftAttachment) {
    for (const prevId of prevLocalIds) {
      if (!nextLocalIds.has(prevId)) {
        trackAttachmentOp(bridge.deleteChatDraftAttachment(authScope, prevId));
      }
    }
  }

  const text = existingRecord?.text ?? "";
  const replyTo = existingRecord?.replyTo ?? null;
  const nextMap: ChatDraftMap = { ...currentMap };
  if (!text && !replyTo && nextMeta.length === 0) {
    delete nextMap[draftKey];
  } else {
    nextMap[draftKey] = {
      text,
      ...(existingRecord?.colleague && { colleague: existingRecord.colleague }),
      ...(replyTo ? { replyTo } : {}),
      ...(nextMeta.length > 0 ? { attachments: nextMeta } : {}),
      updatedAt: Date.now(),
    };
  }

  markKeyDirty(authScope, draftKey);
  writeScopeMap(authScope, nextMap);
  scheduleHostSync(authScope, bridge, true);
}

/**
 * Asynchronously restores persisted draft attachments (IndexedDB on Web, native disk on PC).
 * Returns `null` if the user modified attachments while hydration was in flight.
 */
export async function hydrateChatDraftAttachments(
  authScope: string,
  draftKey: string | null,
  bridge?: HostBridge,
): Promise<IncomingAttachmentFile[] | null> {
  if (!authScope || !draftKey) return [];
  const target = attachmentTargetKey(authScope, draftKey);
  const cached = memoryAttachmentsByTarget.get(target);
  if (cached) return cached;

  const record = readChatDraft(authScope, draftKey);
  const metaList = record?.attachments ?? [];
  if (metaList.length === 0) return [];

  const revBefore = attachmentRevisionsByTarget.get(target) ?? 0;
  const restored: IncomingAttachmentFile[] = [];

  for (const item of metaList) {
    if (item.kind === "preuploaded") {
      restored.push({
        kind: "preuploaded",
        name: item.name,
        mimeType: item.mimeType,
        byteSize: item.byteSize,
        uploadedAssetSha256: item.uploadedAssetSha256,
        ...(item.sourceLabel ? { sourceLabel: item.sourceLabel } : {}),
      });
      continue;
    }
    if (!bridge?.readChatDraftAttachment) continue;
    try {
      const bytes = await bridge.readChatDraftAttachment(authScope, item.id);
      if (bytes && bytes.byteLength > 0) {
        localBytesIdMap.set(bytes, item.id);
        restored.push({
          kind: "local",
          name: item.name,
          mimeType: item.mimeType,
          bytes,
        });
      }
    } catch {
      // Skip unreadable or missing local blobs gracefully.
    }
  }

  if ((attachmentRevisionsByTarget.get(target) ?? 0) !== revBefore) {
    return null;
  }

  if (restored.length > 0) {
    memoryAttachmentsByTarget.set(target, restored);
  }
  return restored;
}

export function resetChatDraftMemoryForTests(options?: { clearStorage?: boolean }): void {
  for (const timer of hostWriteTimers.values()) {
    clearTimeout(timer);
  }
  hostWriteTimers.clear();
  pendingHostWrite.clear();
  inFlightAttachmentOps.clear();
  memoryDraftsByScope.clear();
  memoryAttachmentsByTarget.clear();
  attachmentRevisionsByTarget.clear();
  dirtyKeysByScope.clear();

  if (options?.clearStorage) {
    const storage = getStorage();
    if (storage) {
      try {
        const toRemove: string[] = [];
        for (let i = 0; i < storage.length; i += 1) {
          const key = storage.key(i);
          if (key && key.startsWith(CHAT_DRAFTS_STORAGE_PREFIX)) {
            toRemove.push(key);
          }
        }
        for (const key of toRemove) {
          storage.removeItem(key);
        }
      } catch {
        // Ignore storage errors in tests.
      }
    }
  }
}
