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

  it("drives memory CRUD, daily curation trigger, snapshot diff comparison and restore", async () => {
    const bot = makeBot();
    const api = makeMockApi();
    render(
      <TooltipProvider>
        <BotMemoryModal api={api} bot={bot} locale="en-US" open onOpenChange={vi.fn()} />
      </TooltipProvider>,
    );

    expect(await screen.findByText("Owner prefers Rust over Node for servers")).toBeTruthy();

    // Trigger manual curation
    fireEvent.click(screen.getByTestId("memory-curate-now-btn"));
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

    // Switch to Change history tab -> verify pre_curation badge + rolling snapshot diff + restore
    fireEvent.click(screen.getByRole("radio", { name: "Change history" }));
    expect(await screen.findByText("Before curation")).toBeTruthy();
    fireEvent.click(screen.getByText(/Added 1/));
    expect(await screen.findByText(/Reason: Added manually/)).toBeTruthy();

    fireEvent.click(screen.getByTestId("memory-snapshot-compare-btn"));
    const diffView = await screen.findByTestId("memory-snapshot-diff-view");
    expect(within(diffView).getByText("Daily standup is at 10:00")).toBeTruthy();

    fireEvent.click(screen.getByTestId("memory-snapshot-restore-btn"));
    fireEvent.click(await screen.findByRole("button", { name: "Restore" }));
    await waitFor(() => expect(api.restoreBotMemorySnapshot).toHaveBeenCalledWith(bot.id, "snap-1"));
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
});
