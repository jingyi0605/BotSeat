import { describe, expect, it } from "vitest";
import { buildBotTemplateRecipe } from "../lib/bot-template";
import {
  diffIdentityLines,
  diffMemorySnapshot,
  hasIdentityDraftConflict,
} from "../lib/memory-diff";
import {
  acknowledgeMemoryChanges,
  dispatchMemoryEvent,
  hasUnseenMemoryChange,
  resetMemoryEventState,
  subscribeMemoryChanges,
  subscribeMemoryRefresh,
} from "../lib/memory-events";
import { createMemoryView, isValidMemoryContent, type MemoryViewState } from "../lib/memory-view";
import type { BotMemoryListResponse, BotSummary } from "../lib/types";

describe("Spec 005.1 memory & identity pure utilities", () => {
  it("computes exact (logicalId, tier) snapshot diff and skips erased facts", () => {
    const snapshot = [
      { logicalId: "a", tier: "profile" as const, fact: "Likes Rust" },
      { logicalId: "b", tier: "log" as const, fact: "Old sprint goal" },
      { logicalId: "c", tier: "profile" as const, fact: "Erased secret", erased: true },
    ];
    const current = [
      { logicalId: "a", tier: "profile" as const, fact: "Likes Rust" },
      { logicalId: "d", tier: "profile" as const, fact: "Prefers dark mode" },
    ];
    const diff = diffMemorySnapshot(snapshot, current);
    expect(diff.unchanged.map((f) => f.logicalId)).toEqual(["a"]);
    expect(diff.removed.map((f) => f.logicalId)).toEqual(["b"]);
    expect(diff.added.map((f) => f.logicalId)).toEqual(["d"]);
  });

  it("computes line-level identity LCS diff and detects concurrent draft conflict", () => {
    const lines = diffIdentityLines("Line 1\nLine 2\nLine 3", "Line 1\nLine 2 edited\nLine 3\nLine 4");
    expect(lines).toEqual([
      { kind: "unchanged", text: "Line 1" },
      { kind: "removed", text: "Line 2" },
      { kind: "added", text: "Line 2 edited" },
      { kind: "unchanged", text: "Line 3" },
      { kind: "added", text: "Line 4" },
    ]);

    expect(hasIdentityDraftConflict("My draft", "v1", "v1")).toBe(false);
    expect(hasIdentityDraftConflict("My draft", "v1", "v2")).toBe(true);
    expect(hasIdentityDraftConflict(null, "v1", "v2")).toBe(false);
  });

  it("tracks unseen memory badges per bot and ignores curation/reconnect for badges", () => {
    resetMemoryEventState();
    let badgeTicks = 0;
    const unsubBadge = subscribeMemoryChanges(() => {
      badgeTicks += 1;
    });
    const refreshed: Array<string | null> = [];
    const unsubRefresh = subscribeMemoryRefresh((botId) => {
      refreshed.push(botId);
    });

    dispatchMemoryEvent({
      sequence: "1",
      topic: "memory.curation.changed",
      entityId: "bot-1",
      payload: { botId: "bot-1" },
      createdAt: "2026-12-24T00:00:00Z",
    });
    expect(hasUnseenMemoryChange("bot-1")).toBe(false);
    expect(refreshed).toEqual(["bot-1"]);

    dispatchMemoryEvent({
      sequence: "2",
      topic: "memory.changed",
      entityId: "bot-1",
      payload: { botId: "bot-1" },
      createdAt: "2026-12-24T00:00:01Z",
    });
    expect(hasUnseenMemoryChange("bot-1")).toBe(true);
    expect(badgeTicks).toBe(1);

    acknowledgeMemoryChanges("bot-1");
    expect(hasUnseenMemoryChange("bot-1")).toBe(false);
    expect(badgeTicks).toBe(2);

    unsubBadge();
    unsubRefresh();
  });

  it("rejects stale read responses that began prior to a newer mutation in createMemoryView", async () => {
    let resolveFirstLoad!: (value: BotMemoryListResponse) => void;
    let loadCalls = 0;
    const states: MemoryViewState[] = [];

    const view = createMemoryView({
      load: () => {
        loadCalls += 1;
        if (loadCalls === 1) {
          return new Promise<BotMemoryListResponse>((resolve) => {
            resolveFirstLoad = resolve;
          });
        }
        return Promise.resolve({
          memories: [
            {
              id: "m-new",
              logicalId: "l-new",
              fact: "Fresh fact",
              factHash: "h2",
              tier: "profile",
              origin: "owner",
              createdAt: "2026-12-24T00:00:00Z",
              updatedAt: "2026-12-24T00:00:00Z",
            },
          ],
          revision: 2,
          total: 1,
          limit: 1000,
        });
      },
      remove: async () => {},
      create: async () => ({ duplicate: false }),
      change: (next) => states.push(next),
    });

    const staleRefresh = view.refresh();
    const created = await view.create({ content: "Fresh fact", kind: "profile" });
    expect(created).not.toBeNull();

    // Now resolve the stale first read — it MUST NOT overwrite the newer state.
    resolveFirstLoad({
      memories: [],
      revision: 1,
      total: 0,
      limit: 1000,
    });
    await staleRefresh;

    const finalState = states[states.length - 1];
    expect(finalState.data?.memories.map((m) => m.fact)).toEqual(["Fresh fact"]);
    expect(isValidMemoryContent("   ")).toBe(false);
    expect(isValidMemoryContent("a".repeat(501))).toBe(false);
    expect(isValidMemoryContent("Valid memory")).toBe(true);
    view.stop();
  });

  it("exports portable bot template recipe without model overrides or secrets", () => {
    const bot: BotSummary = {
      id: "b1",
      name: "Analyst",
      title: "Data",
      description: "Analyzes metrics",
      instructions: "Always cite numbers",
      status: "active",
      spaceType: "personal",
      enterpriseLifecycle: "active",
      ownershipEpoch: 1,
      notifyLevel: "every_message",
      model: { providerId: "openai", modelId: "gpt-5" },
      updatedAt: "2026-12-24T00:00:00Z",
    };
    const recipe = buildBotTemplateRecipe(bot, [
      {
        id: "r1",
        name: "Daily report",
        prompt: "Summarize KPIs",
        scheduleKind: "cron",
        cronExpressions: ["0 9 * * 1-5"],
        intervalSeconds: null,
        enabled: true,
        nextRunAt: null,
      },
    ]);
    expect(recipe.profile.name).toBe("Analyst");
    expect(recipe.profile.instructions).toBe("Always cite numbers");
    expect(recipe.routines).toHaveLength(1);
    expect("model" in recipe.profile).toBe(false);
  });
});
