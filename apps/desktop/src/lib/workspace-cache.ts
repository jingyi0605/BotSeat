import type { ChannelDetailSnapshot, ClientBootstrapSnapshot } from "./types";
import type {
  ProjectMessageView,
  ProjectParticipantView,
  ProjectSeatView,
} from "../features/enterprise/types";

const WORKSPACE_CACHE_PREFIX = "botseat:cache:workspace:";
const CHANNEL_CACHE_PREFIX = "botseat:cache:channel:";
const PROJECT_CHAT_CACHE_PREFIX = "botseat:cache:project-chat:";
const MAX_CACHED_MESSAGES = 200;

export interface CachedProjectChatSnapshot {
  projectId: string;
  messages: ProjectMessageView[];
  seats: ProjectSeatView[];
  participants: ProjectParticipantView[];
}

const memoryFallback = new Map<string, string>();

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
    // Storage access blocked
  }
  return null;
}

function readRaw(key: string): string | null {
  const storage = getStorage();
  if (storage) {
    try {
      const value = storage.getItem(key);
      if (value !== null) return value;
    } catch {
      // Fall through to memory fallback
    }
  }
  return memoryFallback.get(key) ?? null;
}

function writeRaw(key: string, value: string): void {
  memoryFallback.set(key, value);
  const storage = getStorage();
  if (storage) {
    try {
      storage.setItem(key, value);
    } catch {
      // Ignore quota / privacy mode errors; memory fallback still holds the entry
    }
  }
}

function workspaceKey(authScope: string): string {
  return `${WORKSPACE_CACHE_PREFIX}${authScope}`;
}

function channelKey(authScope: string, channelId: string): string {
  return `${CHANNEL_CACHE_PREFIX}${authScope}:${channelId}`;
}

function projectChatKey(authScope: string, projectId: string): string {
  return `${PROJECT_CHAT_CACHE_PREFIX}${authScope}:${projectId}`;
}

export function readCachedWorkspaceSnapshot(authScope: string): ClientBootstrapSnapshot | null {
  if (!authScope) return null;
  try {
    const raw = readRaw(workspaceKey(authScope));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<ClientBootstrapSnapshot> | null;
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.bots) || !Array.isArray(parsed.channels)) {
      return null;
    }
    const agentDmIds = new Set(
      parsed.channels.filter((c) => c?.kind === "agent_dm").map((c) => c.id),
    );
    if (agentDmIds.size === 0) {
      return parsed as ClientBootstrapSnapshot;
    }
    return {
      ...(parsed as ClientBootstrapSnapshot),
      channels: parsed.channels.filter((c) => c?.kind !== "agent_dm"),
      latestMessages: Array.isArray(parsed.latestMessages)
        ? parsed.latestMessages.filter((m) => !agentDmIds.has(m.channelId))
        : [],
    };
  } catch {
    return null;
  }
}

export function writeCachedWorkspaceSnapshot(
  authScope: string,
  snapshot: ClientBootstrapSnapshot,
): void {
  if (!authScope) return;
  try {
    writeRaw(workspaceKey(authScope), JSON.stringify(snapshot));
  } catch {
    // Ignore serialization errors
  }
}

export function readCachedChannelDetail(
  authScope: string,
  channelId: string,
): ChannelDetailSnapshot | null {
  if (!authScope || !channelId) return null;
  try {
    const raw = readRaw(channelKey(authScope, channelId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<ChannelDetailSnapshot> | null;
    if (!parsed || typeof parsed !== "object" || parsed.channelId !== channelId || !Array.isArray(parsed.messages)) {
      return null;
    }
    return parsed as ChannelDetailSnapshot;
  } catch {
    return null;
  }
}

export function writeCachedChannelDetail(
  authScope: string,
  detail: ChannelDetailSnapshot,
): void {
  if (!authScope || !detail.channelId) return;
  try {
    const trimmed: ChannelDetailSnapshot =
      detail.messages.length > MAX_CACHED_MESSAGES
        ? { ...detail, messages: detail.messages.slice(-MAX_CACHED_MESSAGES) }
        : detail;
    writeRaw(channelKey(authScope, detail.channelId), JSON.stringify(trimmed));
  } catch {
    // Ignore serialization errors
  }
}

export function readCachedProjectChat(
  authScope: string,
  projectId: string,
): CachedProjectChatSnapshot | null {
  if (!authScope || !projectId) return null;
  try {
    const raw = readRaw(projectChatKey(authScope, projectId));
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<CachedProjectChatSnapshot> | null;
    if (
      !parsed ||
      typeof parsed !== "object" ||
      parsed.projectId !== projectId ||
      !Array.isArray(parsed.messages)
    ) {
      return null;
    }
    return {
      projectId,
      messages: parsed.messages,
      seats: Array.isArray(parsed.seats) ? parsed.seats : [],
      participants: Array.isArray(parsed.participants) ? parsed.participants : [],
    };
  } catch {
    return null;
  }
}

export function writeCachedProjectChat(
  authScope: string,
  snapshot: CachedProjectChatSnapshot,
): void {
  if (!authScope || !snapshot.projectId) return;
  try {
    const trimmed: CachedProjectChatSnapshot =
      snapshot.messages.length > MAX_CACHED_MESSAGES
        ? { ...snapshot, messages: snapshot.messages.slice(-MAX_CACHED_MESSAGES) }
        : snapshot;
    writeRaw(projectChatKey(authScope, snapshot.projectId), JSON.stringify(trimmed));
  } catch {
    // Ignore serialization errors
  }
}

export function clearWorkspaceCacheForScope(authScope: string): void {
  if (!authScope) return;
  const wsKey = workspaceKey(authScope);
  const channelPrefix = `${CHANNEL_CACHE_PREFIX}${authScope}:`;
  const projectChatPrefix = `${PROJECT_CHAT_CACHE_PREFIX}${authScope}:`;

  memoryFallback.delete(wsKey);
  for (const key of Array.from(memoryFallback.keys())) {
    if (key.startsWith(channelPrefix) || key.startsWith(projectChatPrefix)) {
      memoryFallback.delete(key);
    }
  }

  const storage = getStorage();
  if (!storage) return;
  try {
    storage.removeItem(wsKey);
    const keysToRemove: string[] = [];
    for (let i = 0; i < storage.length; i += 1) {
      const key = storage.key(i);
      if (key && (key.startsWith(channelPrefix) || key.startsWith(projectChatPrefix))) {
        keysToRemove.push(key);
      }
    }
    for (const key of keysToRemove) {
      storage.removeItem(key);
    }
  } catch {
    // Ignore storage access errors
  }
}
