import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/Tooltip";
import { ChatView } from "../features/chat/ChatView";
import { BotInspector } from "../features/workspace/BotInspector";
import { IdentityHistoryDialog } from "../features/memory/IdentityHistoryDialog";
import { BotMemoryModal } from "../features/memory/BotMemoryModal";
import { dispatchMemoryEvent, resetMemoryEventState } from "../lib/memory-events";
import type { WorkspaceApi } from "../lib/api-client";
import type { BotSummary, InspectorTarget } from "../lib/types";

function makeBot(overrides: Partial<BotSummary> = {}): BotSummary {
  return {
    id: "bot-1",
    dmChannelId: "chan-bot-1",
    name: "Atlas",
    title: "Planner",
    description: "Helps plan sprints",
    instructions: "Always reply with bullet points.",
    voice: "zh_female_vv_uranus_bigtts",
    targetComputerId: null,
    isPrimary: true,
    status: "active",
    spaceType: "personal",
    enterpriseLifecycle: "active",
    ownershipEpoch: 1,
    icon: "robot-v1-orbit-0000",
    color: "indigo",
    hasAvatar: false,
    avatarUrl: null,
    imageGenerationEnabled: true,
    notificationsEnabled: true,
    notifyLevel: "every_message",
    model: null,
    effectiveModel: { providerId: "openai", modelId: "gpt-5", reasoning: "medium" },
    updatedAt: "2026-12-24T00:00:00Z",
    ...overrides,
  };
}

function makeMockApi(overrides: Partial<WorkspaceApi> = {}): WorkspaceApi {
  const bot = makeBot();
  return {
    getBaseUrl: () => "http://localhost:3000",
    getAuthConfig: vi.fn(),
    login: vi.fn(),
    signOut: vi.fn(),
    getClientBootstrap: vi.fn(),
    getActivityPanel: vi.fn(),
    search: vi.fn(),
    pollEvents: vi.fn(),
    getChannelDetail: vi.fn().mockResolvedValue({
      channelId: "chan-bot-1",
      title: "Atlas",
      kind: "bot_dm",
      messages: [],
      pendingQuestions: [],
      pendingForms: [],
      activeRuns: [],
      pendingExternalDrafts: [],
      pendingSecrets: [],
    }),
    sendChannelMessage: vi.fn(),
    uploadAsset: vi.fn(),
    downloadAsset: vi.fn(),
    transcribeAudio: vi.fn(),
    cancelRun: vi.fn(),
    stopChannelRound: vi.fn(),
    stopChannelBranch: vi.fn(),
    answerQuestion: vi.fn(),
    dismissQuestion: vi.fn(),
    submitUserForm: vi.fn(),
    actOnExternalDraft: vi.fn(),
    submitChannelSecret: vi.fn(),
    listOutcomes: vi.fn(),
    getOutcome: vi.fn(),
    createOutcomeIntake: vi.fn(),
    approveOutcomeContract: vi.fn(),
    updateOutcomeDueDate: vi.fn(),
    updateHumanAction: vi.fn(),
    decideHumanReceipt: vi.fn(),
    decideOutcomeAcceptance: vi.fn(),
    listDecisions: vi.fn(),
    resolveDecision: vi.fn(),
    withdrawDecision: vi.fn(),
    listRoutines: vi.fn(),
    listBotRoutines: vi.fn().mockResolvedValue([
      {
        id: "rtn-1",
        name: "Morning digest",
        prompt: "Summarize overnight updates",
        scheduleKind: "cron",
        cronExpressions: ["0 9 * * 1-5"],
        intervalSeconds: null,
        enabled: true,
        nextRunAt: null,
      },
    ]),
    listGroupRoutines: vi.fn().mockResolvedValue([]),
    toggleRoutine: vi.fn().mockResolvedValue({}),
    testRunRoutine: vi.fn().mockResolvedValue({}),
    listLibrary: vi.fn().mockResolvedValue([]),
    listGroupLibrary: vi.fn().mockResolvedValue([]),
    getPluginCenter: vi.fn().mockResolvedValue({ plugins: [], connectedStorage: [] }),
    installPlugin: vi.fn(),
    connectPlugin: vi.fn(),
    listPluginSkills: vi.fn().mockResolvedValue([]),
    createPluginSkill: vi.fn(),
    deletePluginSkill: vi.fn(),
    getSettingsWorkspace: vi.fn(),
    saveModelProvider: vi.fn(),
    testModelProvider: vi.fn(),
    updateServerRuntime: vi.fn(),
    updateWebProvider: vi.fn(),
    updateNotificationPrefs: vi.fn(),
    issueVncTicket: vi.fn(),
    setScreenTakeover: vi.fn(),
    listInferencePresets: vi.fn(),
    getInferenceSettings: vi.fn().mockResolvedValue({
      inference: { providerId: "openai", modelId: "gpt-5", reasoning: "medium" },
      providers: [
        {
          id: "openai",
          displayName: "OpenAI",
          apiFormat: "openai",
          baseUrl: "https://api.openai.com/v1",
          icon: "openai",
          authKind: "api_key",
          isCustom: false,
          connected: true,
          enabled: true,
        },
      ],
      models: [{ id: "gpt-5", name: "GPT-5", reasoningLevels: ["medium", "high"] }],
    }),
    connectInferenceProvider: vi.fn(),
    startProviderAuth: vi.fn(),
    getProviderAuth: vi.fn(),
    respondProviderAuth: vi.fn(),
    cancelProviderAuth: vi.fn(),
    selectInferenceModel: vi.fn(),
    testInference: vi.fn(),
    createBot: vi.fn(),
    getImageGenerationSettings: vi.fn().mockResolvedValue({ model: { providerId: "openai", modelId: "gpt-image-1" } }),
    listExecutionEnvironments: vi.fn().mockResolvedValue({
      computers: [
        {
          id: "comp-1",
          name: "Cloud Box 1",
          isDefault: true,
          lifecycleState: "ready",
          status: "ready",
          endpointUrl: "http://127.0.0.1:8790",
          browserProfileMode: "shared",
        },
      ],
    }),
    getBotActivityTasks: vi.fn().mockResolvedValue([]),
    getGroupActivityTasks: vi.fn().mockResolvedValue([]),
    getBotDetail: vi.fn().mockResolvedValue(bot),
    updateBot: vi.fn().mockImplementation(async (_id, input) => ({
      ...bot,
      ...input,
      instructions: input.identityRecognition ?? input.instructions ?? bot.instructions,
    })),
    uploadBotAvatar: vi.fn().mockResolvedValue({ ...bot, hasAvatar: true }),
    deleteBotAvatar: vi.fn().mockResolvedValue({ ...bot, hasAvatar: false, avatarUrl: null }),
    listBotIdentityRevisions: vi.fn().mockResolvedValue([
      {
        id: "rev-2",
        botId: "bot-1",
        source: "bot",
        content: "Always reply with bullet points.\nKeep responses concise.",
        charCount: 56,
        createdAt: "2026-12-24T01:00:00Z",
      },
      {
        id: "rev-1",
        botId: "bot-1",
        source: "baseline",
        content: "Always reply with bullet points.",
        charCount: 32,
        createdAt: "2026-12-23T01:00:00Z",
      },
    ]),
    getBotIdentityRevision: vi.fn().mockImplementation(async (_botId, revId) =>
      revId === "rev-2"
        ? {
            id: "rev-2",
            botId: "bot-1",
            source: "bot",
            content: "Always reply with bullet points.\nKeep responses concise.",
            charCount: 56,
            createdAt: "2026-12-24T01:00:00Z",
          }
        : {
            id: "rev-1",
            botId: "bot-1",
            source: "baseline",
            content: "Always reply with bullet points.",
            charCount: 32,
            createdAt: "2026-12-23T01:00:00Z",
          },
    ),
    restoreBotIdentityRevision: vi.fn().mockResolvedValue({
      revision: {
        id: "rev-3",
        botId: "bot-1",
        source: "owner",
        content: "Always reply with bullet points.",
        charCount: 32,
        createdAt: "2026-12-24T02:00:00Z",
      },
      bot: makeBot({ instructions: "Always reply with bullet points." }),
    }),
    listBotMemories: vi.fn().mockResolvedValue({
      memories: [
        {
          id: "mem-1",
          logicalId: "l-1",
          fact: "Owner prefers Rust over Node for servers",
          factHash: "h-1",
          tier: "profile",
          origin: "owner",
          createdAt: "2026-12-23T00:00:00Z",
          updatedAt: "2026-12-23T00:00:00Z",
        },
      ],
      revision: 1,
      total: 1,
      limit: 1000,
    }),
    createBotMemory: vi.fn().mockResolvedValue({
      memory: {
        id: "mem-2",
        logicalId: "l-2",
        fact: "Daily standup is at 10:00",
        factHash: "h-2",
        tier: "log",
        origin: "owner",
        createdAt: "2026-12-24T00:00:00Z",
        updatedAt: "2026-12-24T00:00:00Z",
      },
      duplicate: false,
    }),
    updateBotMemory: vi.fn().mockResolvedValue({}),
    deleteBotMemory: vi.fn().mockResolvedValue(undefined),
    clearBotMemories: vi.fn().mockResolvedValue(undefined),
    listBotMemorySnapshots: vi.fn().mockResolvedValue([
      {
        id: "snap-pre",
        seq: 2,
        kind: "pre_curation",
        source: "curation",
        factCount: 1,
        changes: [],
        createdAt: "2026-12-24T00:00:00Z",
        expiresAt: new Date(Date.now() + 6 * 86_400_000).toISOString(),
      },
      {
        id: "snap-1",
        seq: 1,
        kind: "rolling",
        source: "owner",
        factCount: 1,
        changes: [
          {
            action: "add",
            logicalId: "l-1",
            tier: "profile",
            fact: "Owner prefers Rust over Node for servers",
            reason: "Added manually",
          },
        ],
        createdAt: "2026-12-23T12:00:00Z",
        expiresAt: null,
      },
    ]),
    getBotMemorySnapshot: vi.fn().mockResolvedValue({
      id: "snap-1",
      seq: 1,
      kind: "rolling",
      source: "owner",
      factCount: 1,
      changes: [
        {
          action: "add",
          logicalId: "l-1",
          tier: "profile",
          fact: "Owner prefers Rust over Node for servers",
          reason: "Added manually",
        },
      ],
      facts: [{ logicalId: "l-1", tier: "profile", fact: "Owner prefers Rust over Node for servers" }],
      currentActiveFacts: [
        { logicalId: "l-1", tier: "profile", fact: "Owner prefers Rust over Node for servers" },
        { logicalId: "l-2", tier: "log", fact: "Daily standup is at 10:00" },
      ],
      createdAt: "2026-12-23T12:00:00Z",
      expiresAt: null,
    }),
    restoreBotMemorySnapshot: vi.fn().mockResolvedValue(undefined),
    getBotMemoryCuration: vi.fn().mockResolvedValue({
      botId: "bot-1",
      enabled: true,
      scheduleTime: "03:00",
      timeZone: "Asia/Shanghai",
    }),
    updateBotMemoryCuration: vi.fn().mockResolvedValue({
      botId: "bot-1",
      enabled: false,
      scheduleTime: "04:00",
      timeZone: "Asia/Shanghai",
    }),
    runBotMemoryCuration: vi.fn().mockResolvedValue({
      runId: "run-cur-1",
      status: "deferred",
      queued: true,
      curation: {
        botId: "bot-1",
        enabled: true,
        scheduleTime: "03:00",
        timeZone: "Asia/Shanghai",
        lastStatus: "deferred",
      },
    }),
    getGroupMemberBotIds: vi.fn().mockResolvedValue(["bot-1", "bot-2"]),
    updateGroupProfile: vi.fn().mockResolvedValue(undefined),
    uploadGroupAvatar: vi.fn().mockResolvedValue(undefined),
    deleteGroupAvatar: vi.fn().mockResolvedValue(undefined),
    updateGroupMembers: vi.fn().mockResolvedValue(["bot-1", "bot-2"]),
    updateGroupCoordination: vi.fn().mockResolvedValue(undefined),
    setChannelNotificationMute: vi.fn().mockResolvedValue(undefined),
    getGroupTasksSummary: vi.fn().mockResolvedValue({
      goal: { title: "Ship release", criteria: "All tests green", status: "active" },
      openCount: 2,
      inProgressCount: 1,
      doneCount: 0,
    }),
    getRoutineDetail: vi.fn().mockResolvedValue({
      id: "rtn-1",
      name: "Morning digest",
      prompt: "Summarize overnight updates",
      scheduleKind: "cron",
      cronExpressions: ["0 9 * * 1-5"],
      intervalSeconds: null,
      enabled: true,
      nextRunAt: null,
    }),
    createBotRoutine: vi.fn(),
    createGroupRoutine: vi.fn(),
    updateRoutine: vi.fn(),
    deleteRoutine: vi.fn(),
    listRoutineExecutions: vi.fn().mockResolvedValue([]),
    ...overrides,
  } as WorkspaceApi;
}

afterEach(() => {
  resetMemoryEventState();
});

describe("Spec 005.1 — Inspector 3-mode settings, group coordination, memory & identity UI", () => {
  it("shows memory entry in BOTH summary and settings headers, lights unseen dot on memory.changed, and switches 3 modes", async () => {
    const bot = makeBot();
    const api = makeMockApi();
    render(
      <TooltipProvider>
        <BotInspector
          api={api}
          target={bot}
          bots={[bot]}
          locale="en-US"
          isEnterprise={false}
          enterprisePaused={false}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    // Summary header uses unified mode header, omits bot avatar, and shows memory + settings + close
    expect(screen.getByTestId("inspector-header-summary")).toBeTruthy();
    expect(screen.getByTestId("inspector-memory-btn")).toBeTruthy();
    expect(screen.getByTestId("vnc-takeover-panel")).toBeTruthy();
    expect(document.querySelector(".bs-inspector-avatar")).toBeNull();

    // Real-time memory.changed lights unseen dot
    act(() => {
      dispatchMemoryEvent({
        sequence: "10",
        topic: "memory.changed",
        entityId: bot.id,
        payload: { botId: bot.id },
        createdAt: "2026-12-24T00:00:00Z",
      });
    });
    expect(await screen.findByTestId("inspector-memory-unseen-dot")).toBeTruthy();

    // Switch to settings mode — memory + info buttons present, no redundant left back button
    fireEvent.click(screen.getByTestId("inspector-settings-btn"));
    expect(await screen.findByTestId("bot-settings-panel")).toBeTruthy();
    expect(screen.queryByTestId("inspector-back-btn")).toBeNull();
    expect(screen.getByTestId("inspector-memory-btn")).toBeTruthy();
    expect(screen.getByTestId("bot-model-override-section")).toBeTruthy();

    // Opening memory modal clears unseen dot
    fireEvent.click(screen.getByTestId("inspector-memory-btn"));
    expect(await screen.findByTestId("bot-memory-modal-body")).toBeTruthy();
    expect(screen.queryByTestId("inspector-memory-unseen-dot")).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });

    // Edit identity explicitly and save
    const identityArea = screen.getByLabelText("Identity recognition");
    fireEvent.change(identityArea, { target: { value: "New standing instructions" } });
    fireEvent.click(screen.getByTestId("bot-identity-save-btn"));
    await waitFor(() =>
      expect(api.updateBot).toHaveBeenCalledWith(bot.id, {
        identityRecognition: "New standing instructions",
      }),
    );

    // Open routine editor from settings and return cleanly
    fireEvent.click(screen.getByText("Morning digest"));
    expect(await screen.findByTestId("inspector-routine-editor")).toBeTruthy();
    fireEvent.click(screen.getByTestId("inspector-back-btn"));
    expect(await screen.findByTestId("bot-settings-panel")).toBeTruthy();

    // Settings top-right Info button returns directly to summary/info view
    expect(screen.getByTestId("inspector-info-btn")).toBeTruthy();
    fireEvent.click(screen.getByTestId("inspector-info-btn"));
    expect(await screen.findByTestId("bot-inspector-body")).toBeTruthy();
  });

  it("strictly hides model override and voice settings in enterprise space", async () => {
    const bot = makeBot({ spaceType: "enterprise", voice: null });
    const api = makeMockApi({ getBotDetail: vi.fn().mockResolvedValue(bot) });
    render(
      <TooltipProvider>
        <BotInspector
          api={api}
          target={bot}
          bots={[bot]}
          locale="en-US"
          isEnterprise
          enterprisePaused={false}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByTestId("inspector-settings-btn"));
    expect(await screen.findByTestId("bot-settings-panel")).toBeTruthy();
    expect(screen.queryByTestId("bot-model-override-section")).toBeNull();
    expect(screen.queryByLabelText("Conversation voice")).toBeNull();
  });

  it("supports group member management and full group coordination settings", async () => {
    const bot1 = makeBot({ id: "bot-1", name: "Atlas" });
    const bot2 = makeBot({ id: "bot-2", name: "Ledger" });
    const bot3 = makeBot({ id: "bot-3", name: "Nova" });
    const group: InspectorTarget = {
      kind: "group",
      id: "grp-1",
      name: "Ops Squad",
      description: "Ops coordination",
      groupMode: "relay",
      notificationsMuted: false,
      hasAvatar: false,
      updatedAt: "2026-12-24T00:00:00Z",
    };
    const api = makeMockApi();
    render(
      <TooltipProvider>
        <BotInspector
          api={api}
          target={group}
          bots={[bot1, bot2, bot3]}
          locale="en-US"
          isEnterprise={false}
          enterprisePaused={false}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    expect(await screen.findByTestId("group-add-member-btn")).toBeTruthy();
    // Switch to group settings
    fireEvent.click(screen.getByTestId("inspector-settings-btn"));
    expect(await screen.findByTestId("group-settings-panel")).toBeTruthy();

    // Prefilled goal title & criteria from getGroupTasksSummary
    await waitFor(() =>
      expect(screen.getByLabelText("Goal")).toHaveValue("Ship release"),
    );

    // Switch to coordinated mode and save
    fireEvent.click(screen.getByRole("radio", { name: "Coordinated group" }));
    fireEvent.change(screen.getByLabelText("Acceptance criteria"), {
      target: { value: "All tests green + docs" },
    });
    fireEvent.click(screen.getByTestId("group-coordination-save-btn"));
    await waitFor(() =>
      expect(api.updateGroupCoordination).toHaveBeenCalledWith(
        "grp-1",
        expect.objectContaining({
          groupMode: "coordinated",
          coordinatorBotId: "bot-1",
          goalCriteria: "All tests green + docs",
        }),
      ),
    );
  });

  it("renders group members in a 4-column grid with inline add tile and Show All toggle", async () => {
    const bots = Array.from({ length: 12 }, (_, idx) =>
      makeBot({ id: `bot-${idx + 1}`, name: `Bot ${idx + 1}` }),
    );
    const group: InspectorTarget = {
      kind: "group",
      id: "grp-grid",
      name: "Large Squad",
      description: "Large group",
      groupMode: "coordinated",
      coordinatorBotId: "bot-1",
      notificationsMuted: false,
      hasAvatar: false,
      updatedAt: "2026-12-24T00:00:00Z",
    };
    const onSelectBot = vi.fn();
    const api = makeMockApi({
      getGroupMemberBotIds: vi.fn().mockResolvedValue(bots.map((b) => b.id)),
    });
    render(
      <TooltipProvider>
        <BotInspector
          api={api}
          target={group}
          bots={bots}
          locale="en-US"
          isEnterprise={false}
          enterprisePaused={false}
          onSelectBot={onSelectBot}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    const grid = await screen.findByTestId("group-members-grid");
    expect(grid.className).toContain("grid-cols-4");
    expect(within(grid).getByTestId("group-add-member-btn")).toBeTruthy();

    // Collapsed to 3 rows (You + 10 bots + Add = 12 tiles)
    expect(within(grid).getByText("Bot 10")).toBeTruthy();
    expect(within(grid).queryByText("Bot 11")).toBeNull();
    expect(within(grid).getByLabelText("Coordinator")).toBeTruthy();

    // Expand via "Show All"
    const toggleBtn = screen.getByTestId("group-members-toggle-all");
    expect(toggleBtn).toHaveTextContent("Show All");
    fireEvent.click(toggleBtn);
    expect(within(grid).getByText("Bot 11")).toBeTruthy();
    expect(within(grid).getByText("Bot 12")).toBeTruthy();
    expect(toggleBtn).toHaveTextContent("Show Less");

    // Clicking a member opens private chat; clicking remove opens confirm modal without selecting bot
    fireEvent.click(within(grid).getByRole("button", { name: "Open Bot 1's chat" }));
    expect(onSelectBot).toHaveBeenCalledWith("bot-1");
    onSelectBot.mockClear();

    fireEvent.click(within(grid).getByRole("button", { name: "Remove Bot 2" }));
    expect(onSelectBot).not.toHaveBeenCalled();
    expect(await screen.findByText("Remove Bot 2 from this conversation?")).toBeTruthy();
  });

  it("drives memory CRUD, dream trigger, snapshot diff comparison and restore", async () => {
    const bot = makeBot();
    const api = makeMockApi();
    render(
      <TooltipProvider>
        <BotMemoryModal api={api} bot={bot} locale="en-US" open onOpenChange={vi.fn()} />
      </TooltipProvider>,
    );

    expect(await screen.findByText("Owner prefers Rust over Node for servers")).toBeTruthy();

    // Subtitle collapsed to tips button; search input hidden by default until header search button is clicked
    expect(screen.getByTestId("memory-modal-tips-btn")).toBeTruthy();
    expect(screen.queryByPlaceholderText("Search saved memories")).toBeNull();
    fireEvent.click(screen.getByTestId("memory-search-toggle-btn"));
    const searchInput = await screen.findByPlaceholderText("Search saved memories");
    fireEvent.change(searchInput, { target: { value: "no-match" } });
    expect(screen.queryByText("Owner prefers Rust over Node for servers")).toBeNull();
    fireEvent.click(screen.getByTestId("memory-search-toggle-btn"));
    expect(screen.queryByPlaceholderText("Search saved memories")).toBeNull();
    expect(screen.getByText("Owner prefers Rust over Node for servers")).toBeTruthy();

    // Trigger a manual dream
    fireEvent.click(screen.getByTestId("dream-now-btn"));
    await waitFor(() => expect(api.runBotMemoryCuration).toHaveBeenCalledWith(bot.id));

    // Add memory with reason
    fireEvent.click(screen.getByTestId("memory-add-btn"));
    fireEvent.change(screen.getByLabelText("Content"), {
      target: { value: "Daily standup is at 10:00" },
    });
    fireEvent.change(screen.getByLabelText("Reason (optional)"), {
      target: { value: "Team schedule" },
    });
    fireEvent.click(screen.getByTestId("memory-editor-save-btn"));
    await waitFor(() =>
      expect(api.createBotMemory).toHaveBeenCalledWith(bot.id, {
        content: "Daily standup is at 10:00",
        kind: "profile",
        reason: "Team schedule",
      }),
    );

    // Dream journal tab on a server without dream endpoints falls back to memory snapshots
    fireEvent.click(screen.getByRole("radio", { name: "Dream journal" }));
    expect(await screen.findByTestId("dream-journal-snapshots")).toBeTruthy();
    expect(await screen.findByText("Before dream")).toBeTruthy();
    fireEvent.click(screen.getByText(/Added 1/));
    expect(await screen.findByText(/Reason: Added manually/)).toBeTruthy();

    fireEvent.click(screen.getByTestId("memory-snapshot-compare-btn"));
    const diffView = await screen.findByTestId("memory-snapshot-diff-view");
    expect(within(diffView).getByText("Daily standup is at 10:00")).toBeTruthy();

    fireEvent.click(screen.getByTestId("memory-snapshot-restore-btn"));
    fireEvent.click(await screen.findByRole("button", { name: "Restore" }));
    await waitFor(() => expect(api.restoreBotMemorySnapshot).toHaveBeenCalledWith(bot.id, "snap-1"));
  });

  it("organizes memory edits as dreams: pending review, partial apply, apply mode and undo", async () => {
    const bot = makeBot();
    const autoDream = {
      id: "dream-1",
      botId: "bot-1",
      status: "completed",
      trigger: "scheduled",
      applyMode: "auto" as const,
      review: null,
      startedAt: "2026-12-23T19:00:00Z",
      finishedAt: "2026-12-23T19:01:00Z",
      sessionsReviewed: 3,
      messagesReviewed: 18,
      factsBefore: 2,
      summary: "Replayed three chats and noted the owner's move to Hangzhou.",
      operations: [
        { id: "op-1", action: "add", fact: "Owner lives in Hangzhou", tier: "profile", status: "applied" },
        { id: "op-2", action: "retire", logicalId: "l-old", fact: "Owner lives in Shanghai", reason: "Moved", status: "applied" },
      ],
      preSnapshotId: "snap-pre-dream-1",
      preSnapshotExpiresAt: new Date(Date.now() + 5 * 86_400_000).toISOString(),
    };
    const reviewDream = {
      ...autoDream,
      id: "dream-2",
      trigger: "manual",
      applyMode: "review" as const,
      review: "pending" as const,
      startedAt: "2026-12-24T03:00:00Z",
      summary: "Drafted two memory updates from today's chat.",
      operations: [
        { id: "op-1", action: "add", fact: "Owner prefers Longjing tea", tier: "profile", status: "proposed" },
        { id: "op-2", action: "retire", logicalId: "l-coffee", fact: "Owner drinks coffee daily", status: "proposed" },
      ],
      preSnapshotId: null,
      preSnapshotExpiresAt: null,
    };
    const curationView = {
      botId: "bot-1",
      enabled: true,
      scheduleTime: "03:00",
      timeZone: "Asia/Shanghai",
      applyMode: "review" as const,
      pendingReviewRunId: "dream-2",
      lastRunAt: "2026-12-24T03:00:00Z",
      lastStatus: "completed",
      lastDream: reviewDream,
    };
    const reviewedDream = {
      ...reviewDream,
      review: "applied" as const,
      operations: [
        { ...reviewDream.operations[0], status: "applied" },
        { ...reviewDream.operations[1], status: "discarded" },
      ],
    };
    let currentDreams: Array<typeof reviewDream | typeof autoDream | typeof reviewedDream> = [
      reviewDream,
      autoDream,
    ];
    const api = makeMockApi({
      getBotMemoryCuration: vi.fn().mockResolvedValue(curationView),
      updateBotMemoryCuration: vi.fn().mockResolvedValue({ ...curationView, applyMode: "auto" }),
      runBotMemoryCuration: vi.fn().mockResolvedValue({
        runId: "dream-3",
        status: "completed",
        curation: {
          ...curationView,
          lastStatus: "partial",
          lastDream: { ...autoDream, status: "partial" },
        },
      }),
      listBotDreams: vi.fn(async () => currentDreams),
      reviewBotDream: vi.fn(async () => {
        currentDreams = [reviewedDream, autoDream];
        return { dream: reviewedDream };
      }),
    });
    render(
      <TooltipProvider>
        <BotMemoryModal api={api} bot={bot} locale="en-US" open onOpenChange={vi.fn()} />
      </TooltipProvider>,
    );

    // Dream card: last dream stats, pending review prompt, apply-mode switch, synchronous run refresh & partial status
    expect(await screen.findByText(/Replayed 3 chats · 2 edits to review/)).toBeTruthy();
    expect(screen.getByTestId("dream-pending-review")).toBeTruthy();
    const initialMemoryCalls = (api.listBotMemories as ReturnType<typeof vi.fn>).mock.calls.length;
    fireEvent.click(screen.getByTestId("dream-now-btn"));
    await waitFor(() =>
      expect((api.listBotMemories as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(
        initialMemoryCalls,
      ),
    );
    expect(await screen.findByText(/Hit edit limit/)).toBeTruthy();
    fireEvent.click(screen.getByRole("radio", { name: "Apply automatically" }));
    await waitFor(() =>
      expect(api.updateBotMemoryCuration).toHaveBeenCalledWith(bot.id, { applyMode: "auto" }),
    );

    // Jump to the pending dream and apply only the first proposal; verify memory list refreshes
    const callsBeforeApply = (api.listBotMemories as ReturnType<typeof vi.fn>).mock.calls.length;
    fireEvent.click(within(screen.getByTestId("dream-pending-review")).getByRole("button", { name: "Review" }));
    const detail = await screen.findByTestId("dream-detail");
    expect(within(detail).getByText("Drafted two memory updates from today's chat.")).toBeTruthy();
    fireEvent.click(within(detail).getByRole("checkbox", { name: /Faded: Owner drinks coffee daily/ }));
    fireEvent.click(within(detail).getByTestId("dream-apply-btn"));
    await waitFor(() =>
      expect(api.reviewBotDream).toHaveBeenCalledWith(bot.id, "dream-2", {
        decision: "apply",
        operationIds: ["op-1"],
      }),
    );
    await waitFor(() =>
      expect((api.listBotMemories as ReturnType<typeof vi.fn>).mock.calls.length).toBeGreaterThan(
        callsBeforeApply,
      ),
    );
    expect(await within(detail).findByText("Discarded")).toBeTruthy();

    // Back to the journal, open the auto dream and undo it via its pre-dream snapshot
    fireEvent.click(within(detail).getByRole("button", { name: "Back to dream journal" }));
    fireEvent.click(await screen.findByTestId("dream-item-dream-1"));
    expect(await screen.findByText("Owner lives in Shanghai")).toBeTruthy();
    fireEvent.click(screen.getByTestId("dream-undo-btn"));
    fireEvent.click(await screen.findByTestId("dream-undo-confirm"));
    await waitFor(() =>
      expect(api.restoreBotMemorySnapshot).toHaveBeenCalledWith(bot.id, "snap-pre-dream-1"),
    );

    // Memory snapshots remain reachable from the journal
    fireEvent.click(screen.getByRole("button", { name: "Back to dream journal" }));
    fireEvent.click(await screen.findByTestId("dream-snapshots-btn"));
    expect(await screen.findByTestId("memory-snapshot-history")).toBeTruthy();
  });

  it("falls back silently to memory snapshots when server returns 404 for dreams endpoint", async () => {
    const bot = makeBot();
    const api = makeMockApi({
      listBotDreams: vi.fn().mockRejectedValue({ status: 404, message: "Not Found" }),
    });
    render(
      <TooltipProvider>
        <BotMemoryModal api={api} bot={bot} locale="en-US" open onOpenChange={vi.fn()} />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("radio", { name: "Dream journal" }));
    expect(await screen.findByTestId("dream-journal-snapshots")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("button", { name: "Back to dream journal" })).toBeNull();
  });

  it("renders identity history diff from a chat identity-changed event and restores before change", async () => {
    const bot = makeBot({ instructions: "Always reply with bullet points.\nKeep responses concise." });
    const api = makeMockApi();
    const onRestored = vi.fn();
    render(
      <TooltipProvider>
        <IdentityHistoryDialog
          api={api}
          bot={bot}
          locale="en-US"
          open
          onOpenChange={vi.fn()}
          onRestored={onRestored}
          event={{ revisionId: "rev-2", previousRevisionId: "rev-1", source: "bot", charCount: 56 }}
        />
      </TooltipProvider>,
    );

    expect(await screen.findByText("Keep responses concise.")).toBeTruthy();
    const restoreBefore = screen.getByTestId("identity-restore-before-btn");
    fireEvent.click(restoreBefore);
    await waitFor(() => expect(api.restoreBotIdentityRevision).toHaveBeenCalledWith("bot-1", "rev-1"));
    await waitFor(() => expect(onRestored).toHaveBeenCalled());
    await waitFor(() => expect(api.listBotIdentityRevisions).toHaveBeenCalledTimes(2));
  });

  it("renders identity-changed chat system event without leaking fulltext and opens history dialog on click", async () => {
    const bot = makeBot({
      instructions: "SECRET_IDENTITY_LINE_SHOULD_NOT_LEAK_IN_TIMELINE",
    });
    const api = makeMockApi({
      getChannelDetail: vi.fn().mockResolvedValue({
        channelId: "chan-bot-1",
        title: "Atlas",
        kind: "bot_dm",
        messages: [
          {
            id: "msg-id-1",
            channelId: "chan-bot-1",
            senderKind: "system",
            senderName: "System",
            senderBotId: "bot-1",
            content: "Identity updated",
            status: "complete",
            createdAt: "2026-12-24T01:00:00Z",
            metadata: {
              event: "identity-changed",
              botId: "bot-1",
              revisionId: "rev-2",
              previousRevisionId: "rev-1",
              source: "bot",
              charCount: 56,
            },
          },
        ],
        pendingQuestions: [],
        pendingForms: [],
        activeRuns: [],
        pendingExternalDrafts: [],
        pendingSecrets: [],
      }),
    });

    render(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-bot-1"
          channelTitle="Atlas"
          defaultBotId="bot-1"
          bots={[bot]}
          locale="en-US"
          enterprisePaused={false}
          isEnterprise={false}
          channelKind="bot_dm"
        />
      </TooltipProvider>,
    );

    const eventRow = await screen.findByTestId("chat-identity-changed-event");
    expect(screen.queryByText(/SECRET_IDENTITY_LINE_SHOULD_NOT_LEAK_IN_TIMELINE/)).toBeNull();
    fireEvent.click(within(eventRow).getByRole("button"));
    expect(await screen.findByTestId("identity-history-dialog")).toBeTruthy();
    expect(await screen.findByText("Keep responses concise.")).toBeTruthy();
  });

  it("renders empty identity history cleanly without a stuck loading spinner", async () => {
    const bot = makeBot();
    const api = makeMockApi({
      listBotIdentityRevisions: vi.fn().mockResolvedValue([]),
      getBotIdentityRevision: vi.fn(),
    });
    render(
      <TooltipProvider>
        <IdentityHistoryDialog api={api} bot={bot} locale="en-US" open onOpenChange={vi.fn()} />
      </TooltipProvider>,
    );

    const dialog = await screen.findByTestId("identity-history-dialog");
    expect(await screen.findByText("No identity history yet.")).toBeTruthy();
    expect(dialog.querySelector(".bs-spinner")).toBeNull();
    expect(api.getBotIdentityRevision).not.toHaveBeenCalled();
    expect((screen.getByTestId("identity-restore-this-btn") as HTMLButtonElement).disabled).toBe(true);
  });

  it("stops spinning on identity history load errors and recovers on retry", async () => {
    const bot = makeBot();
    const listMock = vi
      .fn()
      .mockRejectedValueOnce(new Error("network down"))
      .mockResolvedValueOnce([
        {
          id: "rev-agent",
          botId: "bot-1",
          source: "agent",
          content: "Always reply with bullet points.\nAdded by bot.",
          charCount: 46,
          createdAt: "2026-12-24T01:00:00Z",
        },
      ]);
    const api = makeMockApi({
      listBotIdentityRevisions: listMock,
      getBotIdentityRevision: vi.fn().mockResolvedValue({
        id: "rev-agent",
        botId: "bot-1",
        source: "agent",
        content: "Always reply with bullet points.\nAdded by bot.",
        charCount: 46,
        createdAt: "2026-12-24T01:00:00Z",
      }),
    });
    render(
      <TooltipProvider>
        <IdentityHistoryDialog api={api} bot={bot} locale="en-US" open onOpenChange={vi.fn()} />
      </TooltipProvider>,
    );

    const dialog = await screen.findByTestId("identity-history-dialog");
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(screen.queryByText("No identity history yet.")).toBeNull();
    expect(dialog.querySelector(".bs-spinner")).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Added by bot.")).toBeTruthy();
    expect(screen.getByText("Bot")).toBeTruthy();
  });

  it("stops spinning when revision detail fails to load", async () => {
    const bot = makeBot();
    const api = makeMockApi({
      getBotIdentityRevision: vi.fn().mockRejectedValue(new Error("detail failed")),
    });
    render(
      <TooltipProvider>
        <IdentityHistoryDialog api={api} bot={bot} locale="en-US" open onOpenChange={vi.fn()} />
      </TooltipProvider>,
    );

    const dialog = await screen.findByTestId("identity-history-dialog");
    expect(await screen.findByRole("alert")).toBeTruthy();
    expect(dialog.querySelector(".bs-spinner")).toBeNull();
    expect((screen.getByTestId("identity-restore-this-btn") as HTMLButtonElement).disabled).toBe(true);
  });

  it("stops spinning when revision detail fails or event previous revision is unavailable", async () => {
    const bot = makeBot({ instructions: "Current identity" });
    const api = makeMockApi({
      getBotIdentityRevision: vi.fn().mockImplementation(async (_botId, revId) => {
        if (revId === "rev-missing") throw new Error("not found");
        return {
          id: "rev-2",
          botId: "bot-1",
          source: "agent",
          content: "Revised identity text",
          charCount: 21,
          createdAt: "2026-12-24T01:00:00Z",
        };
      }),
    });
    render(
      <TooltipProvider>
        <IdentityHistoryDialog
          api={api}
          bot={bot}
          locale="en-US"
          open
          onOpenChange={vi.fn()}
          event={{
            revisionId: "rev-2",
            previousRevisionId: "rev-missing",
            source: "agent",
            charCount: 21,
          }}
        />
      </TooltipProvider>,
    );

    const dialog = await screen.findByTestId("identity-history-dialog");
    expect(await screen.findByText("Previous identity version is no longer available.")).toBeTruthy();
    expect(await screen.findByText("Revised identity text")).toBeTruthy();
    expect(screen.queryByText("Identical to the compared version.")).toBeNull();
    expect(dialog.querySelector(".bs-spinner")).toBeNull();
    expect((screen.getByTestId("identity-restore-before-btn") as HTMLButtonElement).disabled).toBe(
      true,
    );
  });

  it("renders cloud computer and searchable model override dropdowns with global liquid glass styles", async () => {
    const bot = makeBot({
      model: { providerId: "openai", modelId: "gpt-5", reasoning: "medium" },
    });
    const api = makeMockApi({
      getBotDetail: vi.fn().mockResolvedValue(bot),
      updateBot: vi.fn().mockImplementation(async (_id, input) => ({
        ...bot,
        ...input,
      })),
      getInferenceSettings: vi.fn().mockResolvedValue({
        inference: { providerId: "openai", modelId: "gpt-5", reasoning: "medium" },
        providers: [
          {
            id: "openai",
            displayName: "OpenAI",
            apiFormat: "openai",
            baseUrl: "https://api.openai.com/v1",
            icon: "openai",
            authKind: "api_key",
            isCustom: false,
            connected: true,
            enabled: true,
          },
        ],
        models: [
          { id: "gpt-5", name: "GPT-5", reasoningLevels: ["medium", "high"] },
          { id: "gpt-5-mini", name: "GPT-5 Mini", reasoningLevels: ["low", "medium"] },
        ],
      }),
    });
    render(
      <TooltipProvider>
        <BotInspector
          api={api}
          target={bot}
          bots={[bot]}
          locale="en-US"
          isEnterprise={false}
          enterprisePaused={false}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    fireEvent.click(await screen.findByTestId("inspector-settings-btn"));
    const computerTrigger = await screen.findByRole("combobox", { name: "Cloud computer" });
    fireEvent.click(computerTrigger);
    const computerList = await screen.findByRole("listbox");
    expect(computerList.parentElement?.className).toContain("bs-menu");
    expect(computerList.parentElement?.className).toContain("bs-glass-overlay");
    fireEvent.click(screen.getByRole("option", { name: /^Cloud Box 1/ }));
    await waitFor(() =>
      expect(api.updateBot).toHaveBeenCalledWith("bot-1", { targetComputerId: "comp-1" }),
    );

    const modelTrigger = await screen.findByRole("combobox", { name: "Model" });
    fireEvent.click(modelTrigger);
    const modelList = await screen.findByRole("listbox");
    expect(modelList.parentElement?.className).toContain("bs-menu");
    expect(modelList.parentElement?.className).toContain("bs-glass-overlay");
    const searchInput = screen.getByPlaceholderText("Search model name or ID");
    fireEvent.change(searchInput, { target: { value: "mini" } });
    fireEvent.click(screen.getByRole("option", { name: /GPT-5 Mini/ }));
    await waitFor(() =>
      expect(api.updateBot).toHaveBeenCalledWith("bot-1", {
        model: { providerId: "openai", modelId: "gpt-5-mini", reasoning: "medium" },
      }),
    );
  });

  it("lets a bot opt out of any cloud computer and switch back to the default", async () => {
    const bot = makeBot();
    const api = makeMockApi({
      getBotDetail: vi.fn().mockResolvedValue(bot),
      updateBot: vi.fn().mockImplementation(async (_id, input) => ({ ...bot, ...input })),
    });
    render(
      <TooltipProvider>
        <BotInspector
          api={api}
          target={bot}
          bots={[bot]}
          locale="en-US"
          isEnterprise={false}
          enterprisePaused={false}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    fireEvent.click(await screen.findByTestId("inspector-settings-btn"));
    fireEvent.click(await screen.findByRole("combobox", { name: "Cloud computer" }));
    fireEvent.click(await screen.findByRole("option", { name: "No cloud computer" }));
    await waitFor(() =>
      expect(api.updateBot).toHaveBeenCalledWith("bot-1", {
        environmentMode: "headless_only",
        targetComputerId: null,
      }),
    );
    const trigger = await screen.findByRole("combobox", { name: "Cloud computer" });
    await waitFor(() => expect(trigger.textContent).toContain("No cloud computer"));
    expect(screen.getByText(/runs without a cloud computer/)).toBeTruthy();

    fireEvent.click(trigger);
    fireEvent.click(await screen.findByRole("option", { name: /^Follow default cloud computer/ }));
    await waitFor(() =>
      expect(api.updateBot).toHaveBeenLastCalledWith("bot-1", {
        environmentMode: "default_shared",
        targetComputerId: null,
      }),
    );
  });
});
