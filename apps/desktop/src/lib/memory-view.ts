import type {
  BotMemoryCreateInput,
  BotMemoryListResponse,
  BotMemoryMutationResult,
  BotMemoryUpdateInput,
} from "./types";

export const MAX_MEMORY_CONTENT_CHARS = 500;
export const MAX_MEMORY_REASON_CHARS = 200;

export interface MemoryViewState {
  data: BotMemoryListResponse | null;
  error: string | null;
  loading: boolean;
  pending: string | null;
}

export interface MemoryViewMessages {
  loadFailed: string;
  deleteFailed: string;
  saveFailed: string;
  restoreFailed: string;
  conflict: string;
}

const DEFAULT_MESSAGES: MemoryViewMessages = {
  loadFailed: "Could not load memories. Try again.",
  deleteFailed: "Unable to remove memories right now. Verify your network connection and retry.",
  saveFailed: "Could not save memory. Check your connection and try again.",
  restoreFailed: "Could not restore memory snapshot. Try again.",
  conflict: "This entry was updated elsewhere. Reload the latest version before saving your edits.",
};

export function isValidMemoryContent(content: string): boolean {
  const trimmed = content.trim();
  return trimmed.length > 0 && content.length <= MAX_MEMORY_CONTENT_CHARS;
}

export function isValidMemoryReason(reason?: string): boolean {
  if (!reason) return true;
  return reason.trim().length <= MAX_MEMORY_REASON_CHARS;
}

function isConflictError(error: unknown): boolean {
  return Boolean(
    error &&
      typeof error === "object" &&
      "status" in error &&
      (error as { status?: number }).status === 409,
  );
}

/**
 * Monotonic generation controller for a bot's memory modal:
 * - Serializes refreshes and coalesces bursts while a read or write is in flight.
 * - Rejects any read response started prior to a newer mutation generation so stale reads
 *   never overwrite fresher state.
 */
export function createMemoryView(options: {
  load: () => Promise<BotMemoryListResponse>;
  remove: (id?: string) => Promise<void>;
  create?: (input: BotMemoryCreateInput) => Promise<BotMemoryMutationResult>;
  update?: (id: string, input: BotMemoryUpdateInput) => Promise<BotMemoryMutationResult>;
  restore?: (snapshotId: string) => Promise<void>;
  messages?: Partial<MemoryViewMessages>;
  change: (state: MemoryViewState) => void;
}) {
  const messages: MemoryViewMessages = { ...DEFAULT_MESSAGES, ...options.messages };
  let state: MemoryViewState = { loading: true, data: null, pending: null, error: null };
  let stopped = false;
  let reading = false;
  let dirty = false;
  let generation = 0;
  let mutationError = false;

  const emit = (patch: Partial<MemoryViewState>) => {
    state = { ...state, ...patch };
    if (!stopped) options.change(state);
  };

  const refresh = async (): Promise<BotMemoryListResponse | null> => {
    if (stopped) return null;
    if (reading || state.pending) {
      dirty = true;
      return null;
    }
    reading = true;
    dirty = false;
    const requestGeneration = generation;
    try {
      const data = await options.load();
      if (!stopped && requestGeneration === generation) {
        emit({ data, error: mutationError ? state.error : null, loading: false });
        return data;
      }
      return null;
    } catch {
      if (!stopped && requestGeneration === generation) {
        emit({ error: messages.loadFailed, loading: false });
      }
      return null;
    } finally {
      reading = false;
      if (dirty && !state.pending && !stopped) {
        void refresh();
      }
    }
  };

  const mutate = async <T>(
    pendingKey: string,
    action: () => Promise<T>,
    failureMessage: string,
  ): Promise<T | null> => {
    if (stopped || state.pending) return null;
    generation += 1;
    mutationError = false;
    emit({ pending: pendingKey, error: null });
    try {
      const result = await action();
      if (stopped) return null;
      return result;
    } catch (error) {
      mutationError = true;
      emit({ error: isConflictError(error) ? messages.conflict : failureMessage });
      return null;
    } finally {
      emit({ pending: null });
      if (!stopped) {
        await refresh();
      }
    }
  };

  return {
    refresh,
    async remove(id?: string): Promise<boolean> {
      const res = await mutate(
        id ?? "clear",
        async () => {
          await options.remove(id);
          return true;
        },
        messages.deleteFailed,
      );
      return Boolean(res);
    },
    async create(input: BotMemoryCreateInput): Promise<BotMemoryMutationResult | null> {
      if (!options.create || !isValidMemoryContent(input.content) || !isValidMemoryReason(input.reason)) {
        return null;
      }
      return mutate("create", () => options.create!(input), messages.saveFailed);
    },
    async update(id: string, input: BotMemoryUpdateInput): Promise<BotMemoryMutationResult | null> {
      if (
        !options.update ||
        !isValidMemoryContent(input.content) ||
        !isValidMemoryReason(input.reason)
      ) {
        return null;
      }
      return mutate(id, () => options.update!(id, input), messages.saveFailed);
    },
    async restore(snapshotId: string): Promise<boolean> {
      if (!options.restore) return false;
      const res = await mutate(
        `restore:${snapshotId}`,
        async () => {
          await options.restore!(snapshotId);
          return true;
        },
        messages.restoreFailed,
      );
      return Boolean(res);
    },
    stop() {
      stopped = true;
      generation += 1;
    },
  };
}
