import type { WireProductEvent } from "./types";

const refreshListeners = new Set<(botId: string | null) => void>();
const unseenChangedBots = new Set<string>();
const badgeListeners = new Set<() => void>();

/** Returns whether `botId` has received a `memory.changed` event since last acknowledged. */
export function hasUnseenMemoryChange(botId: string): boolean {
  return unseenChangedBots.has(botId);
}

/** Subscribes to unseen-badge changes (compatible with `useSyncExternalStore`). */
export function subscribeMemoryChanges(listener: () => void): () => void {
  badgeListeners.add(listener);
  return () => {
    badgeListeners.delete(listener);
  };
}

/** Clears the unseen-change dot for `botId` (called when opening its memory modal). */
export function acknowledgeMemoryChanges(botId: string): void {
  if (!unseenChangedBots.delete(botId)) return;
  for (const listener of badgeListeners) listener();
}

/** Subscribes to live memory/curation refresh notifications for open panels. */
export function subscribeMemoryRefresh(listener: (botId: string | null) => void): () => void {
  refreshListeners.add(listener);
  return () => {
    refreshListeners.delete(listener);
  };
}

/** Resets all in-memory indicators (e.g. on account/workspace switch or test teardown). */
export function resetMemoryEventState(): void {
  if (unseenChangedBots.size > 0) {
    unseenChangedBots.clear();
    for (const listener of badgeListeners) listener();
  }
}

/**
 * Dispatches an incoming product event from the workspace stream.
 * - `memory.changed`: sets unseen dot for `botId` and notifies open panels.
 * - `memory.curation.changed`: notifies open curation cards without lighting the unseen dot.
 * - `snapshot.required`: notifies all open memory panels to re-sync without setting dots.
 */
export function dispatchMemoryEvent(event?: WireProductEvent): void {
  if (
    event &&
    event.topic !== "memory.changed" &&
    event.topic !== "memory.curation.changed" &&
    event.topic !== "snapshot.required"
  ) {
    return;
  }

  const botId =
    event && (event.topic === "memory.changed" || event.topic === "memory.curation.changed")
      ? typeof event.payload.botId === "string" && event.payload.botId
        ? event.payload.botId
        : event.entityId ?? null
      : null;

  if (event?.topic === "memory.changed" && botId) {
    unseenChangedBots.add(botId);
    for (const listener of badgeListeners) listener();
  }

  for (const listener of refreshListeners) listener(botId);
}
