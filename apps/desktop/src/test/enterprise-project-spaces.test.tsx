import { act, createRef, useEffect } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { WorkspaceShell } from "../app/WorkspaceShell";
import { TooltipProvider } from "../components/ui/Tooltip";
import { clearWorkspaceCacheForScope } from "../lib/workspace-cache";
import { createEnterpriseClient, isParticipatingProjectChat } from "../features/enterprise/client";
import { ProjectChatView, type ProjectChatViewHandle } from "../features/enterprise/ProjectChatView";
import { ProjectPicker } from "../features/enterprise/ProjectPicker";
import { ProjectSpacesCenter } from "../features/enterprise/ProjectSpacesCenter";
import type { ProjectSummaryView } from "../features/enterprise/types";
import { entTranslate } from "../i18n/enterprise";
import type { WorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { AuthProvider, useAuth } from "../stores/auth";
import { WorkspaceProvider } from "../stores/workspace";
import { T, fakeEnterpriseApi } from "./enterprise-fixtures";

afterEach(() => vi.restoreAllMocks());

const t = (k: Parameters<typeof entTranslate>[1], v?: Record<string, string | number>) =>
  entTranslate("en-US", k, v);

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
        createdAt: "2026-12-31T07:00:00Z",
        updatedAt: "2026-12-31T08:00:00Z",
      },
    ],
    pendingTaskCount: 2,
    seatCount: 2,
    authorizedSeatCount: 2,
    unreadCount: 3,
    lastSyncedSequence: 10,
    pairRoundLimit: 5,
    seatTextLimit: 20,
    historyBackfillLimit: 200,
    updatedAt: "2026-12-31T09:00:00Z",
    ...over,
  };
}

describe("Project chat sidebar visibility (member vs guest vs personal)", () => {
  it("filters out guest participation and discoverable-only entries", () => {
    expect(isParticipatingProjectChat(makeProject())).toBe(true);
    expect(isParticipatingProjectChat(makeProject({ myRole: "GUEST" }))).toBe(false);
    expect(isParticipatingProjectChat(makeProject({ myRole: "guest" }))).toBe(false);
    expect(isParticipatingProjectChat(makeProject({ participation: "discoverable" }))).toBe(false);
  });

  it("shows participating project chat entries in the enterprise bot list and hides guest/discoverable projects", async () => {
    const demo = new DemoWorkspaceApi("enterprise");
    const projectsPayload = {
      enterpriseId: "ent-1",
      enterpriseName: "Acme",
      projects: [
        makeProject({ projectId: "proj-alpha", name: "Alpha Launch", unreadCount: 3 }),
        makeProject({ projectId: "proj-guest", name: "Guest Only", myRole: "GUEST", unreadCount: 5 }),
        makeProject({
          projectId: "proj-open",
          name: "Open Discoverable",
          participation: "discoverable",
          myRole: null,
          mySeats: [],
          unreadCount: 0,
        }),
      ],
    };

    const liveApi = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      getAuthConfig: async () => ({
        mode: "required" as const,
        serverKind: "enterprise" as const,
        space: { spaceKind: "enterprise" as const, enterpriseId: "ent-1", enterpriseName: "Acme" },
      }),
      login: async () => ({
        token: "ent-session-tok-123",
        user: { id: "mem-alice", username: "alice", displayName: "Alice" },
      }),
      getEnterpriseInstanceProvisionStatus: async () => null,
      getAuthToken: () => "ent-session-tok-123",
      requestJson: vi.fn(async (path: string) => {
        if (path.startsWith("/api/enterprise/projects")) {
          if (path.includes("/seats")) return { projectId: "proj-alpha", seats: makeProject().mySeats };
          if (path.includes("/messages")) {
            return { projectId: "proj-alpha", channelId: "hub-chan-1", messages: [], latestSequence: 0 };
          }
          return projectsPayload;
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

    const alphaItem = await screen.findByTestId("project-chat-item-proj-alpha");
    expect(alphaItem).toBeVisible();
    expect(alphaItem).toHaveAttribute("data-roster-kind", "project");
    expect(alphaItem).toHaveTextContent("Alpha Launch");
    expect(alphaItem).toHaveTextContent(T("projectTag"));
    expect(alphaItem).toHaveTextContent("3");

    // Guest and discoverable projects must NEVER appear in the bot list
    expect(screen.queryByTestId("project-chat-item-proj-guest")).toBeNull();
    expect(screen.queryByTestId("project-chat-item-proj-open")).toBeNull();

    // Selecting the project chat opens ProjectChatView
    fireEvent.click(alphaItem);
    expect(await screen.findByTestId("project-chat-view-proj-alpha")).toBeVisible();
  });

  it("hides project chat entries outside enterprise spaces", async () => {
    function PersonalLogin() {
      const { session, enterDemoMode } = useAuth();
      useEffect(() => {
        if (!session) void enterDemoMode("personal");
      }, [session, enterDemoMode]);
      return null;
    }
    render(
      <TooltipProvider>
        <AuthProvider>
          <PersonalLogin />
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
    await screen.findByTestId("sidebar-bot-list");
    expect(screen.queryByTestId(/^project-chat-item-/)).toBeNull();
  });
});

describe("ProjectChatView", () => {
  const seatsFixture = {
    projectId: "proj-alpha",
    seats: [
      {
        seatId: "seat-a",
        projectId: "proj-alpha",
        instanceId: "inst-a",
        ownerMemberId: "mem-alice",
        ownerDisplayName: "Alice",
        botDisplayName: "Jarvis",
        mentionHandle: "Jarvis-Alice",
        status: "AUTHORIZED",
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
      { memberId: "mem-guest", displayName: "Visitor", projectRole: "GUEST" },
    ],
  };

  it("renders human/primary-bot/system messages, task/delivery cards, owner review, and highlighted decision_request cards", async () => {
    const messages = [
      {
        messageId: "m-1",
        projectId: "proj-alpha",
        sequence: 1,
        senderKind: "SYSTEM",
        senderMemberId: "mem-alice",
        senderDisplay: "System",
        messageType: "system",
        content: "Jarvis-Alice joined collaboration",
        mentions: [],
        createdAt: "2026-12-31T08:00:00Z",
      },
      {
        messageId: "m-2",
        projectId: "proj-alpha",
        sequence: 2,
        senderKind: "HUMAN",
        senderMemberId: "mem-alice",
        senderDisplay: "Alice",
        messageType: "text",
        content: "@Jarvis-Alice please coordinate the release checklist",
        mentions: [{ kind: "seat", seatId: "seat-a", handle: "Jarvis-Alice" }],
        createdAt: "2026-12-31T08:01:00Z",
      },
      {
        messageId: "m-3",
        projectId: "proj-alpha",
        sequence: 3,
        senderKind: "PRIMARY_BOT",
        senderMemberId: "mem-alice",
        senderSeatId: "seat-a",
        senderDisplay: "Jarvis",
        ownerDisplay: "Alice",
        messageType: "task_card",
        content: "Build release notes for v2",
        mentions: [{ kind: "seat", seatId: "seat-b", handle: "Friday-Bob" }],
        cardRef: { delegationId: "del-1" },
        cardStatus: "in_progress",
        metadata: { title: "Release Notes", riskLevel: "low" },
        createdAt: "2026-12-31T08:02:00Z",
      },
      {
        messageId: "m-4",
        projectId: "proj-alpha",
        sequence: 4,
        senderKind: "PRIMARY_BOT",
        senderMemberId: "mem-bob",
        senderSeatId: "seat-b",
        senderDisplay: "Friday",
        ownerDisplay: "Bob",
        messageType: "delivery_card",
        content: "Release notes ready for review",
        mentions: [{ kind: "seat", seatId: "seat-a", handle: "Jarvis-Alice" }],
        cardRef: { delegationId: "del-1", deliveryId: "dlv-1", deliveryVersion: 1, reworkRound: 0 },
        cardStatus: "delivered",
        metadata: { title: "Release Notes v1", summary: "All sections drafted" },
        createdAt: "2026-12-31T08:05:00Z",
      },
      {
        messageId: "m-5",
        projectId: "proj-alpha",
        sequence: 5,
        senderKind: "SYSTEM",
        senderMemberId: "mem-alice",
        senderDisplay: "System",
        messageType: "decision_request",
        content: "Jarvis-Alice and Friday-Bob discussed 5 rounds without conclusion; owners please decide.",
        mentions: [
          { kind: "member", memberId: "mem-alice", displayName: "Alice" },
          { kind: "member", memberId: "mem-bob", displayName: "Bob" },
        ],
        cardRef: { referencedMessageIds: ["m-2"] },
        createdAt: "2026-12-31T08:10:00Z",
      },
    ];

    const fake = fakeEnterpriseApi(
      {
        "GET /api/enterprise/projects/proj-alpha/messages": {
          projectId: "proj-alpha",
          channelId: "hub-chan-1",
          messages,
          latestSequence: 5,
        },
        "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
        "POST /api/enterprise/projects/proj-alpha/deliveries/dlv-1/review": {
          delegation: { status: "verified_accepted" },
        },
      },
      { authToken: "ent-sess-42" },
    );
    const client = createEnterpriseClient(fake.api)!;

    render(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject()}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
          currentUserId="mem-alice"
        />
      </TooltipProvider>,
    );

    // Regular group-chat layout: only the top capsule declares the project space.
    const capsule = await screen.findByTestId("project-chat-capsule");
    expect(capsule).toHaveClass("bs-glass-capsule");
    expect(capsule).toHaveTextContent(T("projectTag"));
    expect(screen.getAllByText(T("projectTag"))).toHaveLength(1);
    expect(screen.queryByText(T("projectSenderHuman"))).toBeNull();
    expect(screen.queryByText(T("projectSenderPrimaryBot"))).toBeNull();

    // System notice is a centered caption; my own message sits on the right like a regular chat.
    expect(await screen.findByTestId("project-msg-m-1")).toHaveTextContent("Jarvis-Alice joined collaboration");
    expect(screen.getByTestId("project-msg-m-2")).toHaveAttribute("data-role", "user");
    // Primary-bot messages use the group sender heading with the owner beside the bot name.
    const botRow = screen.getByTestId("project-msg-m-3");
    expect(botRow).toHaveAttribute("data-role", "assistant");
    expect(botRow).toHaveAttribute("data-sender-kind", "PRIMARY_BOT");
    expect(within(botRow).getByText("Jarvis · Alice")).toBeVisible();
    expect(screen.getByTestId("project-task-card-m-3")).toHaveTextContent("Release Notes");

    // Highlighted decision_request card with @-mentioned owners & expandable references
    const decisionCard = screen.getByTestId("project-decision-request-m-5");
    expect(decisionCard).toHaveTextContent(T("projectDecisionRequestCard"));
    expect(decisionCard).toHaveTextContent("@Alice");
    expect(decisionCard).toHaveTextContent("@Bob");
    expect(decisionCard).toHaveTextContent("5 rounds without conclusion");

    // Owner can accept/rework/reject from delivery_card and forwards enterprise session token
    const deliveryCard = screen.getByTestId("project-delivery-card-m-4");
    expect(within(deliveryCard).getByRole("button", { name: T("acceptDelivery") })).toBeVisible();
    expect(within(deliveryCard).getByRole("button", { name: T("requestRework") })).toBeVisible();
    expect(within(deliveryCard).getByRole("button", { name: T("projectCardReject") })).toBeVisible();
    fireEvent.click(within(deliveryCard).getByRole("button", { name: T("acceptDelivery") }));

    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-alpha/deliveries/dlv-1/review")).toHaveLength(1),
    );
    const reviewCall = fake.find("POST", "/api/enterprise/projects/proj-alpha/deliveries/dlv-1/review")[0];
    expect(reviewCall.body).toEqual({ decision: "accept" });
    expect(reviewCall.headers?.["x-botseat-enterprise-session"]).toBe("ent-sess-42");
  });

  it("lists only this project's active seats and non-guest participants in @ picker and sends structured mentions", async () => {
    const fake = fakeEnterpriseApi(
      {
        "GET /api/enterprise/projects/proj-alpha/messages": {
          projectId: "proj-alpha",
          messages: [],
          latestSequence: 0,
        },
        "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
        "POST /api/enterprise/projects/proj-alpha/messages": ({ body }: { body: unknown }) => ({
          created: true,
          message: {
            messageId: "m-new",
            projectId: "proj-alpha",
            sequence: 1,
            senderKind: "HUMAN",
            senderMemberId: "mem-alice",
            senderDisplay: "Alice",
            messageType: "text",
            content: (body as { content: string }).content,
            mentions: (body as { mentions?: unknown[] }).mentions ?? [],
            createdAt: "2026-12-31T09:00:00Z",
          },
        }),
      },
      { authToken: "ent-sess-99" },
    );
    const client = createEnterpriseClient(fake.api)!;

    render(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject()}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );

    const textarea = await screen.findByLabelText(T("projectChatPlaceholder"));
    await waitFor(() =>
      expect(fake.find("GET", "/api/enterprise/projects/proj-alpha/seats")).toHaveLength(1),
    );

    fireEvent.change(textarea, { target: { value: "@", selectionStart: 1 } });
    const picker = await screen.findByTestId("project-mention-picker");

    // Active seats and non-guest participants appear
    expect(within(picker).getByTestId("mention-option-seat:seat-a")).toHaveTextContent("@Jarvis-Alice");
    expect(within(picker).getByTestId("mention-option-seat:seat-b")).toHaveTextContent("@Friday-Bob");
    expect(within(picker).getByTestId("mention-option-member:mem-alice")).toHaveTextContent("@Alice");
    expect(within(picker).getByTestId("mention-option-member:mem-bob")).toHaveTextContent("@Bob");

    // Removed seats and guests NEVER appear
    expect(within(picker).queryByTestId("mention-option-seat:seat-removed")).toBeNull();
    expect(within(picker).queryByTestId("mention-option-member:mem-guest")).toBeNull();

    // Select a seat and submit
    fireEvent.click(within(picker).getByTestId("mention-option-seat:seat-b"));
    fireEvent.change(textarea, { target: { value: "@Friday-Bob please review the draft" } });
    fireEvent.click(screen.getByRole("button", { name: T("send") }));

    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-alpha/messages")).toHaveLength(1),
    );
    const postCall = fake.find("POST", "/api/enterprise/projects/proj-alpha/messages")[0];
    expect(postCall.headers?.["x-botseat-enterprise-session"]).toBe("ent-sess-99");
    expect(postCall.body).toMatchObject({
      content: "@Friday-Bob please review the draft",
      mentions: [
        {
          kind: "seat",
          seatId: "seat-b",
          handle: "Friday-Bob",
          displayName: "Friday",
        },
      ],
    });
  });

  it("shows unauthorized banner with Authorize action when my seat is not AUTHORIZED, and read-only state when archived", async () => {
    const onOpenProjectSpaces = vi.fn();
    const pendingProject = makeProject({
      mySeats: [{ ...makeProject().mySeats[0], status: "PENDING_AUTHORIZATION" }],
    });
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/messages": { projectId: "proj-alpha", messages: [] },
      "GET /api/enterprise/projects/proj-alpha/seats": {
        projectId: "proj-alpha",
        seats: pendingProject.mySeats,
      },
    });
    const client = createEnterpriseClient(fake.api)!;

    const { rerender } = render(
      <TooltipProvider>
        <ProjectChatView
          project={pendingProject}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
          onOpenProjectSpaces={onOpenProjectSpaces}
        />
      </TooltipProvider>,
    );

    expect(await screen.findByTestId("project-seat-unauthorized-banner")).toBeVisible();
    fireEvent.click(screen.getByTestId("project-go-authorize-btn"));
    expect(onOpenProjectSpaces).toHaveBeenCalledWith("proj-alpha");

    // Archived project becomes read-only with composer hidden
    rerender(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject({ status: "ARCHIVED" })}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
          onOpenProjectSpaces={onOpenProjectSpaces}
        />
      </TooltipProvider>,
    );
    expect(await screen.findByTestId("project-archived-banner")).toBeVisible();
    expect(screen.queryByLabelText(T("projectChatPlaceholder"))).toBeNull();
  });

  it("omits afterSequence on initial load, appends SSE incremental refreshes beyond #200, and pages backwards on Load earlier messages", async () => {
    const makeMsg = (seq: number) => ({
      messageId: `m-${seq}`,
      projectId: "proj-alpha",
      sequence: seq,
      senderKind: "HUMAN",
      senderMemberId: "mem-alice",
      senderDisplay: "Alice",
      messageType: "text",
      content: `Message #${seq}`,
      mentions: [],
      createdAt: "2026-12-31T08:00:00Z",
    });

    // Simulate a project with 205 messages: initial load returns latest 200 (seq 6..205)
    const initialWindow = Array.from({ length: 200 }, (_, i) => makeMsg(i + 6));
    const earlierWindow = Array.from({ length: 5 }, (_, i) => makeMsg(i + 1));
    const sseTail = [makeMsg(205), makeMsg(206), makeMsg(207)]; // includes duplicate #205 to verify dedupe

    const requestedPaths: string[] = [];
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/messages": ({ path }: { path: string }) => {
        requestedPaths.push(path);
        const qs = path.includes("?") ? new URLSearchParams(path.split("?")[1]) : new URLSearchParams();
        const after = qs.get("afterSequence");
        if (after === null) {
          return {
            projectId: "proj-alpha",
            channelId: "hub-chan-1",
            afterSequence: 0,
            latestSequence: 205,
            messages: initialWindow,
          };
        }
        if (after === "205") {
          return {
            projectId: "proj-alpha",
            channelId: "hub-chan-1",
            afterSequence: 205,
            latestSequence: 207,
            messages: sseTail,
          };
        }
        if (after === "0") {
          return {
            projectId: "proj-alpha",
            channelId: "hub-chan-1",
            afterSequence: 0,
            latestSequence: 207,
            messages: earlierWindow,
          };
        }
        return { projectId: "proj-alpha", messages: [], latestSequence: 207 };
      },
    });
    const client = createEnterpriseClient(fake.api)!;

    const { rerender } = render(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject()}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );

    // 1. Initial load omitted afterSequence and rendered seq 6..205 + "Load earlier messages" button
    expect(await screen.findByTestId("project-msg-m-6")).toBeVisible();
    expect(screen.getByTestId("project-msg-m-205")).toBeVisible();
    expect(requestedPaths[0]).toBe("/api/enterprise/projects/proj-alpha/messages?limit=200");
    expect(screen.getByTestId("project-load-earlier-btn")).toBeVisible();

    // 2. SSE refresh fetches afterSequence=205 and APPENDS #206 & #207 without losing #6..#205 or duplicating #205
    rerender(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject()}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={1}
        />
      </TooltipProvider>,
    );
    expect(await screen.findByTestId("project-msg-m-207")).toBeVisible();
    expect(requestedPaths[1]).toBe(
      "/api/enterprise/projects/proj-alpha/messages?afterSequence=205&limit=200",
    );
    expect(screen.getByTestId("project-msg-m-6")).toBeVisible();
    expect(screen.getAllByTestId("project-msg-m-205")).toHaveLength(1);

    // 3. Clicking "Load earlier messages" pages backwards (afterSequence=0&limit=5), prepends #1..#5, and hides button
    fireEvent.click(screen.getByTestId("project-load-earlier-btn"));
    expect(await screen.findByTestId("project-msg-m-1")).toBeVisible();
    expect(requestedPaths[2]).toBe(
      "/api/enterprise/projects/proj-alpha/messages?afterSequence=0&limit=5",
    );
    expect(screen.getByTestId("project-msg-m-207")).toBeVisible();
    expect(screen.queryByTestId("project-load-earlier-btn")).toBeNull();
  });

  it("refreshes tail forward from lastSeq without truncating #501-#505 when 500 messages are loaded, while updating recent card state", async () => {
    const makeMsg = (seq: number, over: Record<string, unknown> = {}) => ({
      messageId: `m-${seq}`,
      projectId: "proj-alpha",
      sequence: seq,
      senderKind: "HUMAN",
      senderMemberId: "mem-alice",
      senderDisplay: "Alice",
      messageType: "text",
      content: `Message #${seq}`,
      mentions: [],
      createdAt: "2026-12-31T08:00:00Z",
      ...over,
    });

    const serverMessages: Array<Record<string, unknown>> = Array.from({ length: 500 }, (_, i) => {
      const seq = i + 1;
      if (seq === 498) {
        return makeMsg(seq, {
          senderKind: "PRIMARY_BOT",
          senderMemberId: "mem-bob",
          senderSeatId: "seat-b",
          senderDisplay: "Friday",
          ownerDisplay: "Bob",
          messageType: "delivery_card",
          content: "Deliverable #498",
          cardRef: { delegationId: "del-498", deliveryId: "dlv-498", deliveryVersion: 1 },
          cardStatus: "delivered",
          metadata: { title: "Deliverable 498", summary: "Ready" },
        });
      }
      return makeMsg(seq);
    });

    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/messages": ({ path }: { path: string }) => {
        const qs = path.includes("?") ? new URLSearchParams(path.split("?")[1]) : new URLSearchParams();
        const afterRaw = qs.get("afterSequence");
        const limit = Number(qs.get("limit") ?? 200);
        const latestSequence = serverMessages.reduce(
          (max, m) => Math.max(max, Number(m.sequence)),
          0,
        );
        if (afterRaw === null) {
          const tail = serverMessages.slice(-limit);
          return {
            projectId: "proj-alpha",
            channelId: "hub-chan-1",
            afterSequence: 0,
            latestSequence,
            messages: tail,
          };
        }
        const after = Number(afterRaw);
        const page = serverMessages.filter((m) => Number(m.sequence) > after).slice(0, limit);
        return {
          projectId: "proj-alpha",
          channelId: "hub-chan-1",
          afterSequence: after,
          latestSequence,
          messages: page,
        };
      },
    });
    const client = createEnterpriseClient(fake.api)!;
    const chatRef = createRef<ProjectChatViewHandle>();

    render(
      <TooltipProvider>
        <ProjectChatView
          ref={chatRef}
          project={makeProject()}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );

    // Right-side actions capsule was moved into the project inspector header
    expect(screen.queryByTestId("project-manage-spaces-btn")).toBeNull();

    // Initial load fetches #301..#500; load earlier twice so all 500 messages (#1..#500) are loaded
    expect(await screen.findByTestId("project-msg-m-500")).toBeVisible();
    expect(screen.getByTestId("project-msg-m-301")).toBeVisible();

    fireEvent.click(screen.getByTestId("project-load-earlier-btn"));
    expect(await screen.findByTestId("project-msg-m-101")).toBeVisible();

    fireEvent.click(screen.getByTestId("project-load-earlier-btn"));
    expect(await screen.findByTestId("project-msg-m-1")).toBeVisible();
    expect(screen.queryByTestId("project-load-earlier-btn")).toBeNull();

    // Server receives #501..#505 and updates card #498 to verified_accepted
    serverMessages[497] = {
      ...serverMessages[497],
      cardStatus: "verified_accepted",
    };
    for (let seq = 501; seq <= 505; seq += 1) {
      serverMessages.push(makeMsg(seq));
    }

    // Trigger refresh (invoked by the inspector header refresh button) -> catches up forward AND updates card #498
    act(() => {
      chatRef.current?.refresh();
    });

    expect(await screen.findByTestId("project-msg-m-505")).toBeVisible();
    for (let seq = 501; seq <= 505; seq += 1) {
      expect(screen.getByTestId(`project-msg-m-${seq}`)).toBeVisible();
    }
    expect(screen.getByTestId("project-msg-m-1")).toBeVisible();
    expect(screen.getByTestId("project-delivery-card-m-498")).toHaveTextContent(
      T("status_verified_accepted"),
    );
  });

  it("does not wipe messages, clear draft, or re-show loading skeleton when parent rerenders with a new onMarkRead callback", async () => {
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/messages": {
        projectId: "proj-alpha",
        channelId: "hub-chan-1",
        localChannelId: "local-chan-1",
        latestSequence: 1,
        messages: [
          {
            messageId: "m-stable-1",
            projectId: "proj-alpha",
            sequence: 1,
            senderKind: "HUMAN",
            senderMemberId: "mem-bob",
            senderDisplay: "Bob",
            messageType: "text",
            content: "Stay rendered across parent rerenders",
            mentions: [],
            createdAt: "2026-12-31T08:00:00Z",
          },
        ],
      },
    });
    const client = createEnterpriseClient(fake.api)!;
    const onMarkRead1 = vi.fn();
    const onMarkRead2 = vi.fn();

    const { rerender } = render(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject({ localChannelId: null, unreadCount: 1 })}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
          onMarkRead={onMarkRead1}
        />
      </TooltipProvider>,
    );

    expect(await screen.findByTestId("project-msg-m-stable-1")).toBeVisible();
    expect(onMarkRead1).toHaveBeenCalledWith("local-chan-1");
    expect(fake.find("GET", "/api/enterprise/projects/proj-alpha/messages")).toHaveLength(1);

    const textarea = screen.getByLabelText(T("projectChatPlaceholder")) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Unsent draft text" } });
    expect(textarea.value).toBe("Unsent draft text");

    // Simulate WorkspaceShell rerendering with a brand-new inline onMarkRead & updated project metadata.
    rerender(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject({ localChannelId: "local-chan-1", unreadCount: 0 })}
          client={client}
          locale="en-US"
          paused={false}
          refreshSeq={0}
          onMarkRead={onMarkRead2}
        />
      </TooltipProvider>,
    );

    expect(screen.queryByTestId("chat-loading-state")).toBeNull();
    expect(screen.getByTestId("project-msg-m-stable-1")).toBeVisible();
    expect((screen.getByLabelText(T("projectChatPlaceholder")) as HTMLTextAreaElement).value).toBe(
      "Unsent draft text",
    );
    expect(fake.find("GET", "/api/enterprise/projects/proj-alpha/messages")).toHaveLength(1);
  });

  it("hydrates cached messages immediately when remounting a visited project chat without flashing loading state", async () => {
    const scope = "ent-cache-test-scope";
    clearWorkspaceCacheForScope(scope);
    let resolveSecondFetch: ((val: unknown) => void) | null = null;
    let fetchCount = 0;

    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects/proj-alpha/seats": seatsFixture,
      "GET /api/enterprise/projects/proj-alpha/messages": () => {
        fetchCount += 1;
        if (fetchCount === 1) {
          return {
            projectId: "proj-alpha",
            channelId: "hub-chan-1",
            latestSequence: 1,
            messages: [
              {
                messageId: "m-cached-1",
                projectId: "proj-alpha",
                sequence: 1,
                senderKind: "HUMAN",
                senderMemberId: "mem-alice",
                senderDisplay: "Alice",
                messageType: "text",
                content: "Cached project message",
                mentions: [],
                createdAt: "2026-12-31T08:00:00Z",
              },
            ],
          };
        }
        return new Promise((resolve) => {
          resolveSecondFetch = resolve;
        });
      },
    });
    const client = createEnterpriseClient(fake.api)!;

    const first = render(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject()}
          client={client}
          authScope={scope}
          locale="en-US"
          paused={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );
    expect(await screen.findByTestId("project-msg-m-cached-1")).toBeVisible();
    first.unmount();

    // Remounting (e.g. switching from a bot DM back to the project chat) shows cached messages
    // immediately on the first frame even while the silent tail refresh is still pending.
    render(
      <TooltipProvider>
        <ProjectChatView
          project={makeProject()}
          client={client}
          authScope={scope}
          locale="en-US"
          paused={false}
          refreshSeq={0}
        />
      </TooltipProvider>,
    );
    expect(screen.getByTestId("project-msg-m-cached-1")).toBeVisible();
    expect(screen.queryByTestId("chat-loading-state")).toBeNull();

    // Resolve the background refresh cleanly
    act(() => {
      resolveSecondFetch?.({
        projectId: "proj-alpha",
        channelId: "hub-chan-1",
        latestSequence: 1,
        messages: [],
      });
    });
    await waitFor(() => expect(fetchCount).toBeGreaterThanOrEqual(2));

    clearWorkspaceCacheForScope(scope);
  });
});

describe("ProjectSpacesCenter & ProjectPicker", () => {
  it("lists my non-guest projects, embeds auto-accept rules, and calls seat authorization endpoint on switch toggle", async () => {
    const pendingProject = makeProject({
      projectId: "proj-1",
      name: "Apollo",
      description: "Apollo release",
      myRole: "WORKSPACE_ADMIN",
      pendingTaskCount: 4,
      mySeats: [
        {
          ...makeProject().mySeats[0],
          seatId: "seat-1",
          projectId: "proj-1",
          status: "PENDING_AUTHORIZATION",
        },
      ],
    });
    const guestProject = makeProject({
      projectId: "proj-guest",
      name: "Guest Space",
      myRole: "GUEST",
      mySeats: [],
    });

    const fake = fakeEnterpriseApi(
      {
        "GET /api/enterprise/projects": { projects: [pendingProject, guestProject] },
        "GET /api/enterprise/collab/auto-accept-rules": { rules: [] },
        "POST /api/enterprise/projects/proj-1/seats/seat-1/authorization": ({ body }: { body: unknown }) => ({
          seat: {
            ...pendingProject.mySeats[0],
            status: (body as { action: string }).action === "authorize" ? "AUTHORIZED" : "REVOKED",
          },
        }),
      },
      { authToken: "ent-sess-auth" },
    );
    const client = createEnterpriseClient(fake.api)!;
    const onChanged = vi.fn();

    render(
      <TooltipProvider>
        <ProjectSpacesCenter
          client={client}
          t={t}
          locale="en-US"
          bots={[]}
          paused={false}
          onChanged={onChanged}
        />
      </TooltipProvider>,
    );

    const card = await screen.findByTestId("project-space-card-proj-1");
    expect(card).toHaveTextContent("Apollo");
    expect(card).toHaveTextContent("Apollo release");
    expect(card).toHaveTextContent(T("projectRole_PROJECT_ADMIN"));
    expect(card).toHaveTextContent("Pending tasks: 4");
    expect(screen.queryByTestId("project-space-card-proj-guest")).toBeNull();
    expect(screen.queryByTestId("enterprise-rules")).toBeNull();

    const seatRow = within(card).getByTestId("project-seat-row-seat-1");
    const toggle = within(seatRow).getByRole("switch");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(toggle);

    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-1/seats/seat-1/authorization")).toHaveLength(1),
    );
    const authCall = fake.find("POST", "/api/enterprise/projects/proj-1/seats/seat-1/authorization")[0];
    expect(authCall.body).toEqual({ action: "authorize" });
    expect(authCall.headers?.["x-botseat-enterprise-session"]).toBe("ent-sess-auth");
    await waitFor(() => expect(toggle).toHaveAttribute("aria-checked", "true"));
    expect(onChanged).toHaveBeenCalled();

    // Toggling off calls revoke
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-1/seats/seat-1/authorization")).toHaveLength(2),
    );
    expect(fake.find("POST", "/api/enterprise/projects/proj-1/seats/seat-1/authorization")[1].body).toEqual({
      action: "revoke",
    });
  });

  it("ProjectSpacesCenter lets user select a non-primary bot and switch bots on an authorized seat", async () => {
    const baseSeat = makeProject().mySeats[0];
    const project = makeProject({
      projectId: "proj-custom",
      name: "Custom Bot Project",
      mySeats: [
        {
          ...baseSeat,
          seatId: "seat-custom",
          projectId: "proj-custom",
          status: "PENDING_AUTHORIZATION",
          primaryBotId: null,
          botDisplayName: null,
          mentionHandle: null,
        },
      ],
    });
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/projects": { projects: [project] },
      "GET /api/enterprise/collab/auto-accept-rules": { rules: [] },
      "POST /api/enterprise/projects/proj-custom/seats/seat-custom/authorization": ({
        body,
      }: {
        body: unknown;
      }) => {
        const b = (body ?? {}) as { action?: string; primaryBotId?: string };
        const chosen = b.primaryBotId ?? "bot-primary";
        const name = chosen === "bot-coder" ? "Coder" : "Primary";
        return {
          seat: {
            ...baseSeat,
            seatId: "seat-custom",
            projectId: "proj-custom",
            status: b.action === "revoke" ? "REVOKED" : "AUTHORIZED",
            primaryBotId: chosen,
            botDisplayName: name,
            mentionHandle: `${name}-Alice`,
          },
        };
      },
    });
    const client = createEnterpriseClient(fake.api)!;
    const bots = [
      {
        id: "bot-primary",
        name: "Primary",
        isPrimary: true,
        status: "active",
        spaceType: "enterprise" as const,
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        notifyLevel: "all",
        updatedAt: "2027-01-01T00:00:00Z",
      },
      {
        id: "bot-coder",
        name: "Coder",
        isPrimary: false,
        status: "active",
        spaceType: "enterprise" as const,
        enterpriseLifecycle: "active",
        ownershipEpoch: 1,
        notifyLevel: "all",
        updatedAt: "2027-01-01T00:00:00Z",
      },
    ];

    render(
      <TooltipProvider>
        <ProjectSpacesCenter
          client={client}
          t={t}
          locale="en-US"
          bots={bots}
          paused={false}
        />
      </TooltipProvider>,
    );

    const select = (await screen.findByTestId("project-seat-bot-select-seat-custom")) as HTMLSelectElement;
    // Defaults to primary bot before authorizing
    expect(select.value).toBe("bot-primary");

    // Pick a non-primary bot and authorize
    fireEvent.change(select, { target: { value: "bot-coder" } });
    const toggle = within(screen.getByTestId("project-seat-row-seat-custom")).getByRole("switch");
    fireEvent.click(toggle);

    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-custom/seats/seat-custom/authorization")).toHaveLength(1),
    );
    expect(
      fake.find("POST", "/api/enterprise/projects/proj-custom/seats/seat-custom/authorization")[0].body,
    ).toEqual({ action: "authorize", primaryBotId: "bot-coder" });

    // Switch back to primary bot while authorized -> triggers Switch bot button
    fireEvent.change(select, { target: { value: "bot-primary" } });
    const switchBtn = await screen.findByTestId("project-seat-replace-btn-seat-custom");
    fireEvent.click(switchBtn);

    await waitFor(() =>
      expect(fake.find("POST", "/api/enterprise/projects/proj-custom/seats/seat-custom/authorization")).toHaveLength(2),
    );
    expect(
      fake.find("POST", "/api/enterprise/projects/proj-custom/seats/seat-custom/authorization")[1].body,
    ).toEqual({ action: "authorize", primaryBotId: "bot-primary" });
  });

  it("ProjectPicker displays project names instead of UUID text inputs in single and multi modes", async () => {
    const projects = [
      makeProject({ projectId: "uuid-111", name: "Core Platform" }),
      makeProject({ projectId: "uuid-222", name: "Growth Analytics" }),
    ];
    const fake = fakeEnterpriseApi({ "GET /api/enterprise/projects": { projects } });
    const client = createEnterpriseClient(fake.api)!;
    const onSingle = vi.fn();
    const onMulti = vi.fn();

    render(
      <TooltipProvider>
        <ProjectPicker client={client} t={t} label="Single project" value="" onChange={onSingle} />
        <ProjectPicker
          multiple
          client={client}
          t={t}
          label="Allowed projects"
          value={["uuid-111"]}
          onChange={onMulti}
        />
      </TooltipProvider>,
    );

    // No raw text input for project UUID exists in the picker trigger
    expect(screen.queryByRole("textbox")).toBeNull();

    // Multi-select displays project name rather than raw UUID
    await waitFor(() =>
      expect(screen.getByTestId("project-picker-selected")).toHaveTextContent("Core Platform"),
    );

    fireEvent.click(screen.getByRole("combobox", { name: "Single project" }));
    fireEvent.click(await screen.findByRole("option", { name: /Growth Analytics/ }));
    expect(onSingle).toHaveBeenCalledWith("uuid-222");
  });
});
