import { createRef, useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { createEnterpriseClient } from "../features/enterprise/client";
import {
  ProjectChatView,
  type ProjectChatViewHandle,
} from "../features/enterprise/ProjectChatView";
import { ProjectInspector } from "../features/enterprise/ProjectInspector";
import type { ProjectSummaryView } from "../features/enterprise/types";
import { ENT_EN_US, ENT_ZH_CN } from "../i18n/enterprise";
import type { WorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { BotSummary, PreviewDocumentTarget } from "../lib/types";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";
import { T, apiError, fakeEnterpriseApi } from "./enterprise-fixtures";

afterEach(() => vi.restoreAllMocks());

function makeProject(over: Partial<ProjectSummaryView> = {}): ProjectSummaryView {
  return {
    projectId: "proj-alpha",
    enterpriseId: "ent-1",
    name: "Alpha Launch",
    description: "Cross-instance launch collaboration",
    status: "ACTIVE",
    visibilityScope: "PRIVATE",
    chatChannelId: "hub-chan-1",
    localChannelId: "local-chan-1",
    participation: "member",
    myRole: "PROJECT_MEMBER",
    mySeats: [
      {
        seatId: "seat-a",
        projectId: "proj-alpha",
        instanceId: "inst-a",
        ownerMemberId: "mem-alice",
        ownerDisplayName: "Alice",
        primaryBotId: "bot-jarvis",
        ownershipEpoch: 1,
        botDisplayName: "Jarvis",
        mentionHandle: "Jarvis-Alice",
        status: "AUTHORIZED",
        authorizedAt: "2026-12-31T08:00:00Z",
        authorizedBy: "mem-alice",
        revokedAt: null,
        instanceHealth: "healthy",
        online: true,
        createdAt: "2026-12-31T07:00:00Z",
        updatedAt: "2026-12-31T08:00:00Z",
      },
    ],
    pendingTaskCount: 1,
    seatCount: 2,
    authorizedSeatCount: 2,
    unreadCount: 0,
    lastSyncedSequence: 10,
    pairRoundLimit: 5,
    seatTextLimit: 20,
    historyBackfillLimit: 200,
    updatedAt: "2026-12-31T09:00:00Z",
    ...over,
  };
}

const localBots: BotSummary[] = [
  {
    id: "bot-jarvis",
    name: "Jarvis",
    isPrimary: true,
    status: "idle",
    spaceType: "enterprise",
    enterpriseLifecycle: "active",
    ownershipEpoch: 1,
    notifyLevel: "all",
    updatedAt: "2026-12-31T08:00:00Z",
  },
];

const seatsFixture = {
  projectId: "proj-alpha",
  seats: [
    {
      seatId: "seat-a",
      projectId: "proj-alpha",
      instanceId: "inst-a",
      ownerMemberId: "mem-alice",
      ownerDisplayName: "Alice",
      primaryBotId: "bot-jarvis",
      botDisplayName: "Jarvis",
      mentionHandle: "Jarvis-Alice",
      status: "AUTHORIZED",
      instanceHealth: "healthy",
      instanceOnline: true,
      botAvatarRef: JSON.stringify({ icon: "robot-v1-cat-0100", color: "teal" }),
    },
    {
      seatId: "seat-b",
      projectId: "proj-alpha",
      instanceId: "inst-b",
      ownerMemberId: "mem-bob",
      ownerDisplayName: "Bob",
      botDisplayName: "Friday",
      mentionHandle: "Friday-Bob",
      status: "AUTHORIZED",
      instanceHealth: "offline",
      instanceOnline: false,
      botAvatarRef: null,
    },
    {
      seatId: "seat-removed",
      projectId: "proj-alpha",
      instanceId: "inst-r",
      ownerMemberId: "mem-old",
      ownerDisplayName: "Former",
      mentionHandle: "Old-Former",
      status: "REMOVED",
    },
  ],
  participants: [
    { memberId: "mem-alice", displayName: "Alice", projectRole: "PROJECT_ADMIN" },
    { memberId: "mem-bob", displayName: "Bob", projectRole: "PROJECT_MEMBER" },
    { memberId: "mem-guest", displayName: "Guest User", projectRole: "GUEST" },
    { memberId: "mem-carol", displayName: "Carol", projectRole: "PROJECT_MEMBER" },
  ],
};

describe("Spec 024.1 — Enterprise i18n symmetry", () => {
  it("keeps zh-CN and en-US keys symmetric in i18n/enterprise.ts", () => {
    expect(Object.keys(ENT_ZH_CN).sort()).toEqual(Object.keys(ENT_EN_US).sort());
  });
});

describe("Spec 024.1 Task 3.1 — Project capsule opens inspector & hides pill", () => {
  it("opens ProjectInspector in the workspace inspector container, hides the project capsule while open, and removes the right actions capsule", async () => {
    const demo = new DemoWorkspaceApi("enterprise");
    const project = makeProject();

    const liveApi = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      getAuthConfig: async () => ({
        mode: "required" as const,
        serverKind: "enterprise" as const,
        space: { spaceKind: "enterprise" as const, enterpriseId: "ent-1", enterpriseName: "Acme" },
      }),
      login: async () => ({
        token: "ent-tok-1",
        user: { id: "mem-alice", username: "alice", displayName: "Alice" },
      }),
      getEnterpriseInstanceProvisionStatus: async () => null,
      getAuthToken: () => "ent-tok-1",
      requestJson: vi.fn(async (path: string) => {
        if (path.startsWith("/api/enterprise/projects/proj-alpha/seats")) return seatsFixture;
        if (path.startsWith("/api/enterprise/projects/proj-alpha/messages")) {
          return { projectId: "proj-alpha", channelId: "hub-chan-1", messages: [], latestSequence: 0 };
        }
        if (path.startsWith("/api/enterprise/projects/proj-alpha/schedules")) {
          return { projectId: "proj-alpha", items: [] };
        }
        if (path.startsWith("/api/enterprise/projects/proj-alpha/knowledge")) {
          return { items: [], nextCursor: null, storage: { name: "S3", configured: true } };
        }
        if (path.startsWith("/api/enterprise/projects")) {
          return { enterpriseId: "ent-1", projects: [project] };
        }
        if (path.startsWith("/api/enterprise/collab/delegations")) return { delegations: [] };
        return {};
      }),
      requestRaw: vi.fn(async () => new Response("{}")),
    }) as unknown as WorkspaceApi;

    function EnterpriseLogin() {
      const { session, phase, probeServer, signIn } = useAuth();
      useEffect(() => {
        if (!session && phase === "welcome") {
          void probeServer("https://hub.example.test", "enterprise");
        } else if (!session && phase === "credentials") {
          void signIn("alice", "pw");
        }
      }, [session, phase, probeServer, signIn]);
      return null;
    }

    render(
      <TooltipProvider>
        <AuthProvider createHttpApi={() => liveApi}>
          <EnterpriseLogin />
          <WorkspaceProvider>
            <WorkspaceShell
              locale="en-US"
              appearance="light"
              accent="black"
              glassDisabled={false}
              glassBackend="css-fallback"
              desktopHost
              onChangeLocale={vi.fn()}
              onChangeAppearance={vi.fn()}
              onChangeAccent={vi.fn()}
              onToggleGlassDisabled={vi.fn()}
            />
          </WorkspaceProvider>
        </AuthProvider>
      </TooltipProvider>,
    );

    fireEvent.click(await screen.findByTestId("project-chat-item-proj-alpha"));
    const capsule = await screen.findByTestId("project-chat-capsule");
    expect(capsule).toBeVisible();
    // No separate right-side actions capsule
    expect(screen.queryByTestId("project-manage-spaces-btn")).toBeNull();

    // Clicking the capsule opens the inspector and hides the capsule
    fireEvent.click(capsule);
    expect(await screen.findByTestId("project-inspector-body")).toBeVisible();
    expect(screen.queryByTestId("project-chat-capsule")).toBeNull();
    expect(screen.getByTestId("project-inspector-header-summary")).toHaveTextContent("Alpha Launch");
    expect(screen.getByTestId("project-inspector-refresh-btn")).toBeVisible();
    expect(screen.getByTestId("project-inspector-settings-btn")).toBeVisible();

    // Closing the inspector restores the capsule
    fireEvent.click(screen.getByTestId("project-inspector-close-btn"));
    expect(await screen.findByTestId("project-chat-capsule")).toBeVisible();
  });
});

describe("Spec 024.1 Task 3.1 — ProjectMembersSection", () => {
  it("lists seats and non-guest humans, opens DM on my bot, inserts @mention on others, and shows Authorize for pending seat", async () => {
    const pendingProject = makeProject({
      mySeats: [{ ...makeProject().mySeats[0], status: "PENDING_AUTHORIZATION" }],
    });
    const pendingSeats = {
      ...seatsFixture,
      seats: [
        { ...seatsFixture.seats[0], status: "PENDING_AUTHORIZATION" },
        seatsFixture.seats[1],
        seatsFixture.seats[2],
      ],
    };

    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": pendingSeats,
      "GET /api/enterprise/projects/proj-alpha/schedules": { items: [] },
      "GET /api/enterprise/projects/proj-alpha/messages": { projectId: "proj-alpha", messages: [] },
    });
    const client = createEnterpriseClient(fake.api)!;
    const onSelectBot = vi.fn();
    const onOpenProjectSpaces = vi.fn();
    const chatRef = createRef<ProjectChatViewHandle>();

    render(
      <TooltipProvider>
        <ProjectChatView
          ref={chatRef}
          project={pendingProject}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
          currentUserId="mem-alice"
          inspectorOpen
        />
        <ProjectInspector
          project={pendingProject}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          onSelectBot={onSelectBot}
          onInsertMention={(target, token) => chatRef.current?.insertMention(target, token)}
          onOpenProjectSpaces={onOpenProjectSpaces}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    const members = await screen.findByTestId("project-members-section");
    const mySeatRow = await within(members).findByTestId("project-member-seat-seat-a");
    const otherSeatRow = within(members).getByTestId("project-member-seat-seat-b");

    // Seat details: merged "<bot>-<owner>" title, @handle + owner role, status badge, online
    // indicator, and parsed botAvatarRef / fallback letter
    expect(within(mySeatRow).getByTestId("project-seat-title-seat-a")).toHaveTextContent(
      /^Jarvis-Alice$/,
    );
    expect(within(otherSeatRow).getByTestId("project-seat-title-seat-b")).toHaveTextContent(
      /^Friday-Bob$/,
    );
    expect(mySeatRow).toHaveTextContent("@Jarvis-Alice");
    expect(mySeatRow).toHaveTextContent(T("projectRole_PROJECT_ADMIN"));
    expect(mySeatRow).toHaveTextContent(T("projectSeatStatus_PENDING_AUTHORIZATION"));
    expect(within(mySeatRow).getByTestId("project-seat-online-dot-seat-a")).toHaveAttribute(
      "data-online",
      "true",
    );
    expect(mySeatRow.querySelector('[data-robot-icon="robot-v1-cat-0100"]')).not.toBeNull();
    expect(within(otherSeatRow).getByTestId("project-seat-online-dot-seat-b")).toHaveAttribute(
      "data-online",
      "false",
    );
    expect(within(otherSeatRow).getByTestId("project-seat-avatar-letter-seat-b")).toHaveTextContent(
      "F",
    );

    // Removed seats and guests never render
    expect(within(members).queryByTestId("project-member-seat-seat-removed")).toBeNull();
    expect(within(members).queryByTestId("project-member-human-mem-guest")).toBeNull();

    // Seat owners are merged into their bot row; only seatless non-guest humans render as people
    expect(within(members).queryByTestId("project-member-human-mem-alice")).toBeNull();
    expect(within(members).queryByTestId("project-member-human-mem-bob")).toBeNull();
    const humanCarol = within(members).getByTestId("project-member-human-mem-carol");
    expect(humanCarol).toHaveTextContent("Carol");
    expect(humanCarol).toHaveTextContent(T("projectRole_PROJECT_MEMBER"));
    // No separate "bots" / "participants" group headers
    expect(within(members).queryByText(T("projectInspectorBotsGroup"))).toBeNull();
    expect(within(members).queryByText(T("projectInspectorHumansGroup"))).toBeNull();

    // Pending seat shows Authorize button
    fireEvent.click(within(mySeatRow).getByTestId("project-member-authorize-seat-a"));
    expect(onOpenProjectSpaces).toHaveBeenCalledWith("proj-alpha");

    // Clicking my own bot opens its DM
    fireEvent.click(within(mySeatRow).getByRole("button", { name: /Jarvis/i }));
    expect(onSelectBot).toHaveBeenCalledWith("bot-jarvis");

    // Clicking another member's bot inserts @mention into the project composer
    fireEvent.click(within(otherSeatRow).getByRole("button", { name: /@Friday-Bob/i }));
    const textarea = screen.getByLabelText(T("projectChatPlaceholder")) as HTMLTextAreaElement;
    expect(textarea.value).toContain("@Friday-Bob");

    // Clicking a human inserts @name into the composer
    fireEvent.click(within(members).getByTestId("project-member-human-mem-carol").querySelector("button")!);
    expect(textarea.value).toContain("@Carol");
  });
});

describe("Spec 024.1 Task 3.2 — ProjectSchedulesPanel & InspectorRoutineEditor adapter", () => {
  it("sorts mine first, allows creating/editing/toggling/test-running/deleting own schedules, shows unsynced/paused/run status, and keeps peer schedules read-only", async () => {
    const schedulesFixture = [
      {
        scheduleId: "sched-peer",
        projectId: "proj-alpha",
        seatId: "seat-b",
        routineRef: "rout-peer",
        botDisplayName: "Friday",
        ownerMemberId: "mem-bob",
        ownerDisplayName: "Bob",
        ownedByMe: false,
        name: "Alpha Peer Check",
        promptSummary: "Check staging metrics",
        scheduleKind: "interval",
        intervalSeconds: 3600,
        timezone: "UTC",
        status: "paused",
        nextRunAt: null,
        lastRunAt: "2026-12-31T08:00:00Z",
        lastRunStatus: "skipped_paused",
        updatedAt: "2026-12-31T08:00:00Z",
      },
      {
        scheduleId: "sched-mine",
        projectId: "proj-alpha",
        seatId: "seat-a",
        routineRef: "rout-mine",
        botDisplayName: "Jarvis",
        ownerMemberId: "mem-alice",
        ownerDisplayName: "Alice",
        ownedByMe: true,
        name: "Zeta Daily Digest",
        promptSummary: "Summarize open project tasks",
        scheduleKind: "cron",
        cronExpression: "0 9 * * 1-5",
        intervalSeconds: null,
        timezone: "Asia/Shanghai",
        status: "enabled",
        nextRunAt: "2027-01-01T01:00:00Z",
        lastRunAt: "2026-12-31T01:00:00Z",
        lastRunStatus: "succeeded",
        updatedAt: "2026-12-31T09:00:00Z",
        hubSynced: false,
      },
    ];

    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/schedules": { items: schedulesFixture },
      "GET /api/enterprise/projects/proj-alpha/schedules/rout-mine": {
        ownedByMe: true,
        hubSynced: false,
        routine: {
          id: "rout-mine",
          name: "Zeta Daily Digest",
          prompt: "Summarize open project tasks in detail",
          schedule_kind: "cron",
          cron_expression: "0 9 * * 1-5",
          timezone: "Asia/Shanghai",
          enabled: true,
        },
        executions: [
          { id: "ex-1", status: "succeeded", startedAt: "2026-12-31T01:00:00Z" },
        ],
      },
      "POST /api/enterprise/projects/proj-alpha/schedules": ({ body }: { body: unknown }) => ({
        schedule: { ...schedulesFixture[1], scheduleId: "sched-new", name: (body as { name: string }).name },
      }),
      "PATCH /api/enterprise/projects/proj-alpha/schedules/rout-mine": {
        schedule: schedulesFixture[1],
      },
      "POST /api/enterprise/projects/proj-alpha/schedules/rout-mine/toggle": {
        schedule: { ...schedulesFixture[1], status: "disabled" },
      },
      "POST /api/enterprise/projects/proj-alpha/schedules/rout-mine/test-run": { ok: true },
      "DELETE /api/enterprise/projects/proj-alpha/schedules/rout-mine": { ok: true },
    });
    const client = createEnterpriseClient(fake.api)!;

    render(
      <TooltipProvider>
        <ProjectInspector
          project={makeProject()}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    const list = await screen.findByTestId("project-schedules-list");
    const rows = within(list).getAllByRole("listitem");
    // Mine sorted first even though alphabetically "Zeta" > "Alpha"
    expect(rows[0]).toHaveAttribute("data-testid", "project-schedule-row-sched-mine");
    expect(rows[1]).toHaveAttribute("data-testid", "project-schedule-row-sched-peer");

    // Own row shows unsynced badge, last run status, and toggle/test/delete actions
    expect(within(rows[0]).getByTestId("project-schedule-unsynced-sched-mine")).toHaveTextContent(
      T("projectScheduleUnsynced"),
    );
    expect(rows[0]).toHaveTextContent(T("projectScheduleRunStatus_succeeded"));
    expect(within(rows[0]).getByTestId("project-schedule-toggle-sched-mine")).toBeVisible();
    expect(within(rows[0]).getByTestId("project-schedule-test-sched-mine")).toBeVisible();
    expect(within(rows[0]).getByTestId("project-schedule-delete-sched-mine")).toBeVisible();

    // Peer row shows paused & skipped_paused, and NO edit/toggle/test/delete buttons
    expect(rows[1]).toHaveTextContent(T("projectScheduleStatus_paused"));
    expect(rows[1]).toHaveTextContent(T("projectScheduleRunStatus_skipped_paused"));
    expect(within(rows[1]).queryByTestId("project-schedule-toggle-sched-peer")).toBeNull();
    expect(within(rows[1]).queryByTestId("project-schedule-test-sched-peer")).toBeNull();
    expect(within(rows[1]).queryByTestId("project-schedule-delete-sched-peer")).toBeNull();

    // Quick toggle & test-run call the schedule endpoints
    fireEvent.click(within(rows[0]).getByTestId("project-schedule-toggle-sched-mine"));
    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-alpha/schedules/rout-mine/toggle")).toHaveLength(1),
    );
    fireEvent.click(within(rows[0]).getByTestId("project-schedule-test-sched-mine"));
    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-alpha/schedules/rout-mine/test-run")).toHaveLength(1),
    );

    // Clicking peer row opens read-only view with no inputs or edit controls
    fireEvent.click(within(rows[1]).getByRole("button"));
    const readOnly = await screen.findByTestId("project-schedule-readonly-view");
    expect(readOnly).toHaveTextContent("Alpha Peer Check");
    expect(readOnly).toHaveTextContent("Check staging metrics");
    expect(within(readOnly).queryByRole("textbox")).toBeNull();
    expect(within(readOnly).queryByRole("button")).toBeNull();

    // Back to summary, click "New schedule" -> bound to my primary bot, creates via POST
    fireEvent.click(screen.getByTestId("project-inspector-back-btn"));
    fireEvent.click(await screen.findByTestId("project-new-schedule-btn"));
    expect(await screen.findByTestId("project-schedule-bound-bot-hint")).toHaveTextContent("Jarvis");

    fireEvent.change(document.getElementById("routine-name-input")!, {
      target: { value: "Weekly Sync" },
    });
    fireEvent.change(document.getElementById("routine-prompt-input")!, {
      target: { value: "Post weekly summary" },
    });
    fireEvent.change(document.getElementById("routine-timezone-input")!, {
      target: { value: "Asia/Shanghai" },
    });
    fireEvent.click(screen.getByRole("button", { name: /create/i }));

    await waitFor(() =>
      expect(
        fake.calls.filter(
          (c) => c.method === "POST" && c.path === "/api/enterprise/projects/proj-alpha/schedules",
        ),
      ).toHaveLength(1),
    );
    const createdCall = fake.calls.find(
      (c) => c.method === "POST" && c.path === "/api/enterprise/projects/proj-alpha/schedules",
    )!;
    expect(createdCall.body).toMatchObject({
      name: "Weekly Sync",
      prompt: "Post weekly summary",
      scheduleKind: "cron",
      timezone: "Asia/Shanghai",
    });

    // Clicking own schedule opens InspectorRoutineEditor in edit mode and PATCHes on save
    const ownRow = await screen.findByTestId("project-schedule-row-sched-mine");
    fireEvent.click(within(ownRow).getAllByRole("button")[0]);
    expect(await screen.findByDisplayValue("Zeta Daily Digest")).toBeVisible();
    fireEvent.change(document.getElementById("routine-name-input")!, {
      target: { value: "Zeta Daily Digest v2" },
    });
    fireEvent.click(screen.getByRole("button", { name: /save routine/i }));
    await waitFor(() =>
      expect(
        fake.find("PATCH", "/api/enterprise/projects/proj-alpha/schedules/rout-mine"),
      ).toHaveLength(1),
    );
    expect(
      fake.find("PATCH", "/api/enterprise/projects/proj-alpha/schedules/rout-mine")[0].body,
    ).toMatchObject({ name: "Zeta Daily Digest v2" });
  });

  it("hides New schedule button when the user has no authorized seat", async () => {
    const noAuthProject = makeProject({
      mySeats: [{ ...makeProject().mySeats[0], status: "PENDING_AUTHORIZATION" }],
    });
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": {
        projectId: "proj-alpha",
        seats: noAuthProject.mySeats,
        participants: [],
      },
      "GET /api/enterprise/projects/proj-alpha/schedules": { items: [] },
    });
    const client = createEnterpriseClient(fake.api)!;

    render(
      <TooltipProvider>
        <ProjectInspector
          project={noAuthProject}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    await screen.findByTestId("project-schedules-panel");
    expect(screen.queryByTestId("project-new-schedule-btn")).toBeNull();
  });
});

describe("Spec 024.1 Task 3.3 — ProjectKnowledgePanel & DeliveryCardBlock save-to-knowledge", () => {
  it("shows unconfigured empty state and hides upload when storage.configured=false", async () => {
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/schedules": { items: [] },
      "GET /api/enterprise/projects/proj-alpha/knowledge": {
        items: [],
        nextCursor: null,
        storage: { name: null, configured: false },
      },
    });
    const client = createEnterpriseClient(fake.api)!;

    render(
      <TooltipProvider>
        <ProjectInspector
          project={makeProject()}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("radio", { name: T("projectInspectorTabKnowledge") }));
    const empty = await screen.findByTestId("project-knowledge-unconfigured");
    expect(empty).toHaveTextContent(T("projectKnowledgeStorageNotConfigured"));
    expect(screen.queryByTestId("project-knowledge-upload-btn")).toBeNull();
    expect(screen.queryByTestId("project-knowledge-file-input")).toBeNull();
  });

  it("supports upload with headers & error feedback, delete permission & confirm modal, search filter, pagination, and preview", async () => {
    let failNextUpload = false;
    const item1 = {
      itemId: "k-1",
      projectId: "proj-alpha",
      fileName: "architecture.md",
      mimeType: "text/markdown",
      sizeBytes: 2048,
      sha256: "abc",
      uploadedBy: { memberId: "mem-alice", displayName: "Alice" },
      sourceKind: "UPLOAD",
      sourceDeliveryId: null,
      canDelete: true,
      createdAt: "2026-12-31T08:00:00Z",
      updatedAt: "2026-12-31T08:00:00Z",
    };
    const item2 = {
      itemId: "k-2",
      projectId: "proj-alpha",
      fileName: "peer-spec.pdf",
      mimeType: "application/pdf",
      sizeBytes: 4096,
      sha256: "def",
      uploadedBy: { memberId: "mem-bob", displayName: "Bob" },
      sourceKind: "DELIVERY",
      sourceDeliveryId: "dlv-1",
      canDelete: false,
      createdAt: "2026-12-31T08:10:00Z",
      updatedAt: "2026-12-31T08:10:00Z",
    };

    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/schedules": { items: [] },
      "GET /api/enterprise/projects/proj-alpha/knowledge": ({ path }: { path: string }) => {
        const qs = path.includes("?") ? new URLSearchParams(path.split("?")[1]) : new URLSearchParams();
        if (qs.get("cursor") === "cur-2") {
          return {
            items: [item2],
            nextCursor: null,
            storage: { name: "OSS", configured: true },
          };
        }
        return {
          items: [item1],
          nextCursor: "cur-2",
          storage: { name: "OSS", configured: true },
        };
      },
      "POST /api/enterprise/projects/proj-alpha/knowledge": () => {
        if (failNextUpload) {
          throw apiError(413, "project_knowledge_too_large", "File too large");
        }
        return new Response(
          JSON.stringify({
            item: {
              ...item1,
              itemId: "k-uploaded",
              fileName: "计划.md",
            },
          }),
          { status: 201, headers: { "content-type": "application/json" } },
        );
      },
      "GET /api/enterprise/projects/proj-alpha/knowledge/k-1": () =>
        new Response("# Architecture", {
          status: 200,
          headers: { "content-type": "text/markdown" },
        }),
      "DELETE /api/enterprise/projects/proj-alpha/knowledge/k-1": { ok: true },
    });
    const client = createEnterpriseClient(fake.api)!;
    const onPreviewDocument = vi.fn<(doc: PreviewDocumentTarget) => void>();

    render(
      <TooltipProvider>
        <ProjectInspector
          project={makeProject()}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          onPreviewDocument={onPreviewDocument}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("radio", { name: T("projectInspectorTabKnowledge") }));
    const row1 = await screen.findByTestId("project-knowledge-row-k-1");
    expect(row1).toHaveTextContent("architecture.md");
    expect(row1).toHaveTextContent("Alice");
    expect(within(row1).getByTestId("project-knowledge-delete-k-1")).toBeInTheDocument();

    // Load more appends k-2, which has canDelete=false so delete button is hidden
    fireEvent.click(screen.getByTestId("project-knowledge-load-more-btn"));
    const row2 = await screen.findByTestId("project-knowledge-row-k-2");
    expect(row2).toHaveTextContent("peer-spec.pdf");
    expect(within(row2).queryByTestId("project-knowledge-delete-k-2")).toBeNull();

    // Clicking previewable item fetches binary content and opens AttachmentPreviewModal
    fireEvent.click(within(row1).getByRole("button", { name: /architecture\.md/i }));
    await waitFor(() => expect(onPreviewDocument).toHaveBeenCalledTimes(1));
    expect(onPreviewDocument.mock.calls[0][0]).toMatchObject({
      id: "k-1",
      name: "architecture.md",
      mimeType: "text/markdown",
    });

    // Upload sends URL-encoded x-botseat-file-name header
    const fileInput = screen.getByTestId("project-knowledge-file-input") as HTMLInputElement;
    const file = new File(["# Plan"], "计划.md", { type: "text/markdown" });
    fireEvent.change(fileInput, { target: { files: [file] } });
    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-alpha/knowledge")).toHaveLength(1),
    );
    const uploadCall = fake.find("POST", "/api/enterprise/projects/proj-alpha/knowledge")[0];
    expect(uploadCall.headers?.["x-botseat-file-name"]).toBe(encodeURIComponent("计划.md"));

    // Drag-and-drop upload works on the knowledge panel
    const panel = screen.getByTestId("project-knowledge-panel");
    const dropped = new File(["dropped"], "notes.txt", { type: "text/plain" });
    fireEvent.drop(panel, { dataTransfer: { files: [dropped] } });
    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-alpha/knowledge")).toHaveLength(2),
    );
    expect(
      fake.find("POST", "/api/enterprise/projects/proj-alpha/knowledge")[1].headers?.[
        "x-botseat-file-name"
      ],
    ).toBe(encodeURIComponent("notes.txt"));

    // Upload error surfaces readable message
    failNextUpload = true;
    const bigFile = new File(["x"], "huge.bin", { type: "application/octet-stream" });
    fireEvent.change(fileInput, { target: { files: [bigFile] } });
    expect(await screen.findByTestId("project-knowledge-upload-error")).toHaveTextContent(
      T("errProjectKnowledgeTooLarge"),
    );

    // Delete requires confirm modal
    fireEvent.click(within(row1).getByTestId("project-knowledge-delete-k-1"));
    fireEvent.click(await screen.findByTestId("project-knowledge-confirm-delete-btn"));
    await waitFor(() =>
      expect(fake.find("DELETE", "/api/enterprise/projects/proj-alpha/knowledge/k-1")).toHaveLength(1),
    );
  });

  it("shows Save to knowledge on accepted DeliveryCardBlock for initiating owner and calls delivery knowledge endpoint", async () => {
    const messages = [
      {
        messageId: "m-accepted",
        projectId: "proj-alpha",
        sequence: 1,
        senderKind: "PRIMARY_BOT",
        senderMemberId: "mem-bob",
        senderSeatId: "seat-b",
        senderDisplay: "Friday",
        ownerDisplay: "Bob",
        messageType: "delivery_card",
        content: "Final release report",
        mentions: [{ kind: "seat", seatId: "seat-a", handle: "Jarvis-Alice" }],
        cardRef: { delegationId: "del-1", deliveryId: "dlv-accepted", deliveryVersion: 1 },
        cardStatus: "verified_accepted",
        metadata: { title: "Release Report", summary: "Verified" },
        createdAt: "2026-12-31T08:00:00Z",
      },
      {
        messageId: "m-pending",
        projectId: "proj-alpha",
        sequence: 2,
        senderKind: "PRIMARY_BOT",
        senderMemberId: "mem-bob",
        senderSeatId: "seat-b",
        senderDisplay: "Friday",
        ownerDisplay: "Bob",
        messageType: "delivery_card",
        content: "Pending review",
        mentions: [{ kind: "seat", seatId: "seat-a", handle: "Jarvis-Alice" }],
        cardRef: { delegationId: "del-2", deliveryId: "dlv-pending", deliveryVersion: 1 },
        cardStatus: "delivered",
        metadata: { title: "Draft", summary: "Pending" },
        createdAt: "2026-12-31T08:05:00Z",
      },
      {
        messageId: "m-third-party-accepted",
        projectId: "proj-alpha",
        sequence: 3,
        senderKind: "PRIMARY_BOT",
        senderMemberId: "mem-bob",
        senderSeatId: "seat-b",
        senderDisplay: "Friday",
        ownerDisplay: "Bob",
        messageType: "delivery_card",
        content: "Accepted by Carol, not Alice",
        mentions: [{ kind: "seat", seatId: "seat-carol", handle: "Nova-Carol" }],
        cardRef: { delegationId: "del-3", deliveryId: "dlv-carol", deliveryVersion: 1 },
        cardStatus: "verified_accepted",
        metadata: {
          title: "Carol Task",
          summary: "Done",
          initiatorMemberId: "mem-carol",
        },
        createdAt: "2026-12-31T08:10:00Z",
      },
    ];

    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/messages": {
        projectId: "proj-alpha",
        messages,
        latestSequence: 3,
      },
      "POST /api/enterprise/projects/proj-alpha/deliveries/dlv-accepted/knowledge": {
        item: {
          itemId: "k-from-dlv",
          projectId: "proj-alpha",
          fileName: "release-report.md",
          mimeType: "text/markdown",
          sizeBytes: 1024,
          sha256: "zzz",
          sourceKind: "DELIVERY",
          sourceDeliveryId: "dlv-accepted",
          canDelete: true,
          createdAt: "2026-12-31T09:00:00Z",
          updatedAt: "2026-12-31T09:00:00Z",
        },
      },
    });
    const client = createEnterpriseClient(fake.api)!;
    const onDeliverySavedToKnowledge = vi.fn();

    render(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject()}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
          currentUserId="mem-alice"
          onDeliverySavedToKnowledge={onDeliverySavedToKnowledge}
        />
      </TooltipProvider>,
    );

    const acceptedCard = await screen.findByTestId("project-delivery-card-m-accepted");
    const saveBtn = within(acceptedCard).getByTestId("delivery-save-knowledge-m-accepted");
    expect(saveBtn).toBeVisible();

    // Unaccepted delivery card must NOT show Save to knowledge
    const pendingCard = screen.getByTestId("project-delivery-card-m-pending");
    expect(within(pendingCard).queryByTestId("delivery-save-knowledge-m-pending")).toBeNull();

    // Accepted delivery card initiated by a third party (Carol) must NOT show Save to knowledge to Alice
    const carolCard = screen.getByTestId("project-delivery-card-m-third-party-accepted");
    expect(
      within(carolCard).queryByTestId("delivery-save-knowledge-m-third-party-accepted"),
    ).toBeNull();

    fireEvent.click(saveBtn);
    await waitFor(() =>
      expect(
        fake.find("POST", "/api/enterprise/projects/proj-alpha/deliveries/dlv-accepted/knowledge"),
      ).toHaveLength(1),
    );
    expect(
      await within(acceptedCard).findByTestId("delivery-saved-knowledge-m-accepted"),
    ).toHaveTextContent(T("projectDeliverySavedToKnowledge"));
    expect(onDeliverySavedToKnowledge).toHaveBeenCalledTimes(1);
  });

  it("honors pendingDelete on project schedules, debounces knowledge search, scopes knowledge refresh, and uses XHR when baseUrl is empty", async () => {
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/schedules": {
        schedules: [
          {
            scheduleId: "sched-del",
            projectId: "proj-alpha",
            seatId: "seat-a",
            routineRef: "rout-del",
            botDisplayName: "Jarvis",
            ownerMemberId: "mem-alice",
            ownerDisplayName: "Alice",
            ownedByMe: true,
            name: "Deleting Schedule",
            promptSummary: "Being deleted",
            scheduleKind: "cron",
            cronExpression: "0 9 * * *",
            status: "disabled",
            updatedAt: "2026-12-31T09:00:00Z",
            hubSynced: false,
            pendingDelete: true,
          },
        ],
      },
      "GET /api/enterprise/projects/proj-alpha/knowledge": ({ path }: { path: string }) => {
        const qs = path.includes("?")
          ? new URLSearchParams(path.split("?")[1])
          : new URLSearchParams();
        if (qs.get("cursor") === "cur-2") {
          return {
            items: [
              {
                itemId: "k-page2",
                projectId: "proj-alpha",
                fileName: "page2.md",
                mimeType: "text/markdown",
                sizeBytes: 100,
                sha256: "p2",
                sourceKind: "UPLOAD",
                canDelete: true,
                createdAt: "2026-12-31T08:00:00Z",
                updatedAt: "2026-12-31T08:00:00Z",
              },
            ],
            nextCursor: null,
            storage: { name: "OSS", configured: true },
          };
        }
        return {
          items: [
            {
              itemId: "k-page1",
              projectId: "proj-alpha",
              fileName: qs.get("query") ? `filtered-${qs.get("query")}.md` : "page1.md",
              mimeType: "text/markdown",
              sizeBytes: 100,
              sha256: "p1",
              sourceKind: "UPLOAD",
              canDelete: true,
              createdAt: "2026-12-31T08:00:00Z",
              updatedAt: "2026-12-31T08:00:00Z",
            },
          ],
          nextCursor: qs.get("query") ? null : "cur-2",
          storage: { name: "OSS", configured: true },
        };
      },
    });
    const client = createEnterpriseClient(fake.api)!;

    const { rerender } = render(
      <TooltipProvider>
        <ProjectInspector
          project={makeProject()}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          enterpriseRefreshSeq={0}
          knowledgeRefreshSeq={0}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );

    // pendingDelete schedule shows Deleting badge and hides toggle/test/delete controls
    const pendingRow = await screen.findByTestId("project-schedule-row-sched-del");
    expect(
      within(pendingRow).getByTestId("project-schedule-pending-delete-sched-del"),
    ).toHaveTextContent(T("projectSchedulePendingDelete"));
    expect(within(pendingRow).queryByTestId("project-schedule-toggle-sched-del")).toBeNull();
    expect(within(pendingRow).queryByTestId("project-schedule-test-sched-del")).toBeNull();
    expect(within(pendingRow).queryByTestId("project-schedule-delete-sched-del")).toBeNull();

    // Switch to Knowledge tab and load page 2
    fireEvent.click(screen.getByRole("radio", { name: T("projectInspectorTabKnowledge") }));
    await screen.findByTestId("project-knowledge-row-k-page1");
    fireEvent.click(screen.getByTestId("project-knowledge-load-more-btn"));
    await screen.findByTestId("project-knowledge-row-k-page2");
    const kbCallsBefore = fake.find("GET", "/api/enterprise/projects/proj-alpha/knowledge").length;

    // Bumping unrelated enterpriseRefreshSeq must NOT reset knowledge list to page 1!
    rerender(
      <TooltipProvider>
        <ProjectInspector
          project={makeProject()}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          enterpriseRefreshSeq={5}
          knowledgeRefreshSeq={0}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );
    expect(screen.getByTestId("project-knowledge-row-k-page2")).toBeVisible();
    expect(fake.find("GET", "/api/enterprise/projects/proj-alpha/knowledge")).toHaveLength(
      kbCallsBefore,
    );

    // Bumping knowledgeRefreshSeq (for this project) DOES reload page 1
    rerender(
      <TooltipProvider>
        <ProjectInspector
          project={makeProject()}
          client={client}
          bots={localBots}
          locale="en-US"
          paused={false}
          currentUserId="mem-alice"
          enterpriseRefreshSeq={5}
          knowledgeRefreshSeq={1}
          onClose={vi.fn()}
        />
      </TooltipProvider>,
    );
    await waitFor(() =>
      expect(fake.find("GET", "/api/enterprise/projects/proj-alpha/knowledge")).toHaveLength(
        kbCallsBefore + 1,
      ),
    );

    // Search input debounces 300ms before calling listProjectKnowledge
    const callsBeforeSearch = fake.find(
      "GET",
      "/api/enterprise/projects/proj-alpha/knowledge",
    ).length;
    fireEvent.change(screen.getByTestId("project-knowledge-search"), {
      target: { value: "arch" },
    });
    // Immediately after typing, no new request has fired yet
    expect(fake.find("GET", "/api/enterprise/projects/proj-alpha/knowledge")).toHaveLength(
      callsBeforeSearch,
    );
    await waitFor(
      () =>
        expect(fake.find("GET", "/api/enterprise/projects/proj-alpha/knowledge")).toHaveLength(
          callsBeforeSearch + 1,
        ),
      { timeout: 1_000 },
    );
    expect(
      fake.find("GET", "/api/enterprise/projects/proj-alpha/knowledge").at(-1)?.path,
    ).toContain("query=arch");

    // Upload progress still uses XMLHttpRequest with a relative URL when baseUrl === ""
    const openedUrls: string[] = [];
    const origXhr = globalThis.XMLHttpRequest;
    class FakeRelativeXhr {
      upload: { onprogress?: (ev: { lengthComputable: boolean; loaded: number; total: number }) => void } = {};
      withCredentials = false;
      status = 201;
      responseText = JSON.stringify({
        item: {
          itemId: "k-rel",
          projectId: "proj-alpha",
          fileName: "rel.txt",
          mimeType: "text/plain",
          sizeBytes: 3,
          sha256: "rel",
          sourceKind: "UPLOAD",
          canDelete: true,
          createdAt: "2026-12-31T08:00:00Z",
          updatedAt: "2026-12-31T08:00:00Z",
        },
      });
      onload: (() => void) | null = null;
      onerror: (() => void) | null = null;
      open(_method: string, url: string) {
        openedUrls.push(url);
      }
      setRequestHeader() {}
      send() {
        this.upload.onprogress?.({ lengthComputable: true, loaded: 50, total: 100 });
        this.onload?.();
      }
    }
    globalThis.XMLHttpRequest = FakeRelativeXhr as unknown as typeof XMLHttpRequest;
    try {
      const relApi = Object.assign({}, fake.api, { getBaseUrl: () => "" }) as WorkspaceApi;
      const relClient = createEnterpriseClient(relApi)!;
      const progressEvents: number[] = [];
      const uploaded = await relClient.uploadProjectKnowledge(
        "proj-alpha",
        new File(["abc"], "rel.txt", { type: "text/plain" }),
        (p) => progressEvents.push(p),
      );
      expect(uploaded.itemId).toBe("k-rel");
      expect(openedUrls).toEqual(["/api/enterprise/projects/proj-alpha/knowledge"]);
      expect(progressEvents).toEqual([50, 100]);
    } finally {
      globalThis.XMLHttpRequest = origXhr;
    }
  });
});
