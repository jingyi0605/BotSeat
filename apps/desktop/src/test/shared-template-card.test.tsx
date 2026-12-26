import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ChatCardRenderer } from "../features/chat/ChatCards";
import { mapMetadataToInteractiveCard, type WorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { BotTemplateRecipe, ChatInteractiveCard } from "../lib/types";

const SAMPLE_RECIPE: BotTemplateRecipe = {
  profile: {
    name: "Release Captain",
    description: "Coordinates weekly release checklists, changelogs, and rollout verification.",
    avatarColor: "#3b82f6",
    avatarShape: "classic",
  },
  memory: [
    { kind: "profile", content: "Always verify semantic version tags before publishing." },
    { kind: "log", content: "Release freeze occurs every Thursday at 18:00." },
  ],
  skills: [
    {
      name: "changelog-writer",
      description: "Drafts concise release notes from merged PRs.",
      content: "Group merged pull requests by user-facing impact and highlight breaking changes.",
    },
  ],
  routines: [
    {
      slug: "friday-release",
      name: "Friday Release Check",
      description: "Audit open blockers before tagging.",
      content: "Verify CI status, release notes, and rollback plan.",
    },
  ],
  plugins: [
    {
      pluginId: "github",
      name: "GitHub",
      description: "PR, release, and tag management",
    },
  ],
  visibility: "team",
};

function makeTemplateCard(
  overrides: Partial<Extract<ChatInteractiveCard, { kind: "bot_template" }>> = {},
): Extract<ChatInteractiveCard, { kind: "bot_template" }> {
  return {
    kind: "bot_template",
    cardId: "msg-tpl-1",
    cardState: "published",
    version: 1,
    recipe: SAMPLE_RECIPE,
    ...overrides,
  };
}

describe("Spec 005.1 Stage 6 — Shared Bot Role-Template Card", () => {
  it("maps both botTemplateRecipe and OutcomeGo template.recipe metadata shapes for bot senders only", () => {
    // 1. botseat-rs CreateBotShareJson metadata shape (no cardState -> defaults to published)
    const rsMeta = {
      type: "bot-template",
      botTemplateRecipe: SAMPLE_RECIPE,
    };
    expect(mapMetadataToInteractiveCard(rsMeta, "m1", "user", null)).toBeUndefined();
    const mappedRs = mapMetadataToInteractiveCard(rsMeta, "m1", "bot", "bot-src");
    expect(mappedRs?.kind).toBe("bot_template");
    if (mappedRs?.kind === "bot_template") {
      expect(mappedRs.cardState).toBe("published");
      expect(mappedRs.version).toBe(1);
      expect(mappedRs.recipe.profile.name).toBe("Release Captain");
      expect(mappedRs.recipe.skills).toHaveLength(1);
      expect(mappedRs.recipe.plugins).toHaveLength(1);
    }

    // 2. OutcomeGo template.recipe + draft cardState + version
    const otMeta = {
      type: "bot-template",
      cardState: "draft",
      template: {
        version: 3,
        digest: "abc123",
        recipe: SAMPLE_RECIPE,
      },
    };
    const mappedOt = mapMetadataToInteractiveCard(otMeta, "m2", "bot", "bot-src");
    expect(mappedOt?.kind).toBe("bot_template");
    if (mappedOt?.kind === "bot_template") {
      expect(mappedOt.cardState).toBe("draft");
      expect(mappedOt.version).toBe(3);
      expect(mappedOt.digest).toBe("abc123");
    }

    // 3. Empty placeholder metadata stays undefined
    expect(mapMetadataToInteractiveCard({ type: "bot-template" }, "m3", "bot", "b")).toBeUndefined();
  });

  it("renders recipe details, drills down through TemplateDetailsModal, and returns cleanly", async () => {
    render(<ChatCardRenderer card={makeTemplateCard()} locale="en-US" />);

    expect(screen.getByTestId("card-bot-template")).toBeInTheDocument();
    expect(screen.getByText("Release Captain")).toBeInTheDocument();
    expect(screen.getByTestId("bot-template-state-badge")).toHaveTextContent("Published");
    expect(screen.getByText("2 memories")).toBeInTheDocument();
    expect(screen.getByText("1 skill")).toBeInTheDocument();
    expect(screen.getByText("1 routine")).toBeInTheDocument();
    expect(screen.getByText("1 plugin")).toBeInTheDocument();
    expect(screen.getByText("changelog-writer")).toBeInTheDocument();
    expect(screen.getByText("GitHub")).toBeInTheDocument();

    // Open read-only details modal
    fireEvent.click(screen.getByTestId("bot-template-view-details"));
    expect(await screen.findByTestId("template-details-modal")).toHaveAttribute(
      "data-page",
      "overview",
    );

    // Drill into Context -> Skill content -> Back -> Back
    fireEvent.click(screen.getByTestId("template-row-context"));
    expect(screen.getByTestId("template-details-modal")).toHaveAttribute("data-page", "context");
    expect(
      screen.getByText("Always verify semantic version tags before publishing."),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("template-skill-0"));
    expect(screen.getByTestId("template-details-modal")).toHaveAttribute("data-page", "content");
    expect(
      screen.getByText(
        "Group merged pull requests by user-facing impact and highlight breaking changes.",
      ),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByLabelText("Back to context"));
    expect(screen.getByTestId("template-details-modal")).toHaveAttribute("data-page", "context");

    fireEvent.click(screen.getByLabelText("Back to template"));
    expect(screen.getByTestId("template-details-modal")).toHaveAttribute("data-page", "overview");

    // Drill into Integrations
    fireEvent.click(screen.getByTestId("template-row-integrations"));
    expect(screen.getByTestId("template-details-modal")).toHaveAttribute(
      "data-page",
      "integrations",
    );
    expect(screen.getByText("PR, release, and tag management")).toBeInTheDocument();
  });

  it("publishes draft card, imports idempotently, refreshes workspace, and navigates to the new bot", async () => {
    const mutateSharedTemplate = vi.fn(
      async (messageId: string, action: "import" | "publish" | "unpublish") => {
        if (action === "publish") {
          return {
            accepted: true,
            message: { id: messageId, metadata: { cardState: "published" } },
            runId: null,
          };
        }
        return {
          accepted: true,
          botId: "bot-imported-99",
          dmChannelId: "chan-imported-99",
          message: { id: messageId, metadata: { cardState: "published" } },
          runId: null,
        };
      },
    );
    const onRefreshWorkspace = vi.fn();
    const onRefreshCard = vi.fn();
    const onOpenBot = vi.fn();

    const api = {
      mutateSharedTemplate,
    } as unknown as WorkspaceApi;

    render(
      <ChatCardRenderer
        card={makeTemplateCard({ cardState: "draft", version: 2 })}
        locale="zh-CN"
        api={api}
        onRefreshWorkspace={onRefreshWorkspace}
        onRefreshCard={onRefreshCard}
        onOpenBot={onOpenBot}
      />,
    );

    expect(screen.getByTestId("bot-template-state-badge")).toHaveTextContent("草稿");
    expect(screen.getByText("草稿状态：发布前仅你可见。")).toBeInTheDocument();

    // 1. Publish draft -> becomes published
    fireEvent.click(screen.getByTestId("bot-template-publish"));
    await waitFor(() => {
      expect(screen.getByTestId("bot-template-state-badge")).toHaveTextContent("已发布");
    });
    expect(mutateSharedTemplate).toHaveBeenCalledWith(
      "msg-tpl-1",
      "publish",
      expect.any(String),
    );
    expect(onRefreshCard).toHaveBeenCalledTimes(1);

    // 2. Import published template -> uses stable importId, refreshes workspace, shows Open Bot button
    fireEvent.click(screen.getByTestId("bot-template-import"));
    await waitFor(() => {
      expect(screen.getByTestId("bot-template-imported-status")).toBeInTheDocument();
    });
    expect(mutateSharedTemplate).toHaveBeenLastCalledWith(
      "msg-tpl-1",
      "import",
      expect.any(String),
    );
    expect(onRefreshWorkspace).toHaveBeenCalledTimes(1);

    // 3. Click "打开机器人" navigates directly to imported bot
    fireEvent.click(screen.getByTestId("bot-template-open-bot"));
    expect(onOpenBot).toHaveBeenCalledWith("bot-imported-99");
  });

  it("enforces enterprise space visibility messaging and disabled state when paused", async () => {
    render(
      <ChatCardRenderer
        card={makeTemplateCard({
          cardState: "draft",
          recipe: { ...SAMPLE_RECIPE, visibility: "public" },
        })}
        locale="en-US"
        isEnterprise
        disabled
      />,
    );

    expect(screen.getByText("Enterprise only")).toBeInTheDocument();
    expect(
      screen.getByText(/Enterprise Template Center/),
    ).toBeInTheDocument();
    expect(screen.getByTestId("bot-template-publish")).toBeDisabled();

    // Details modal never shows "Public" in enterprise space
    fireEvent.click(screen.getByTestId("bot-template-view-details"));
    const modal = await screen.findByTestId("template-details-modal");
    expect(modal).toBeInTheDocument();
    expect(screen.queryByText("Public")).not.toBeInTheDocument();
  });

  it("shows Enterprise Template Center distribution notice on default published enterprise cards", () => {
    render(
      <ChatCardRenderer
        card={makeTemplateCard({
          cardState: "published",
          recipe: { ...SAMPLE_RECIPE, visibility: "public" },
        })}
        locale="zh-CN"
        isEnterprise
      />,
    );

    expect(screen.getByText("企业空间内")).toBeInTheDocument();
    expect(screen.getByTestId("bot-template-context-hint")).toHaveTextContent("企业模板中心");
  });

  it("supports publish, idempotent import, recipe fetch, and unpublish in DemoWorkspaceApi", async () => {
    const demo = new DemoWorkspaceApi("personal");
    const bootstrap = await demo.getClientBootstrap();
    const channelId = bootstrap.channels[0]!.id;
    const detail = await demo.getChannelDetail(channelId);
    // Inject a draft bot-template message into demo channel state for verification
    const demoInternal = demo as unknown as {
      channels: Record<string, { channelId: string; messages: Array<Record<string, unknown>> }>;
    };
    demoInternal.channels[channelId]!.messages.push({
      id: "demo-tpl-msg-1",
      channelId,
      senderKind: "bot",
      senderBotId: bootstrap.bots[0]!.id,
      senderName: bootstrap.bots[0]!.name,
      content: "Shared Bot Role Template: Release Captain",
      createdAt: new Date().toISOString(),
      metadata: { type: "bot-template", cardState: "draft", botTemplateRecipe: SAMPLE_RECIPE },
      card: makeTemplateCard({ cardId: "demo-tpl-msg-1", cardState: "draft" }),
    });
    expect(detail.channelId).toBe(channelId);

    const fetchedRecipe = await demo.getSharedTemplateRecipe("demo-tpl-msg-1");
    expect(fetchedRecipe.profile.name).toBe("Release Captain");

    // Draft blocks import
    await expect(
      demo.mutateSharedTemplate("demo-tpl-msg-1", "import", "demo-import-001"),
    ).rejects.toThrow(/Publish/);

    // Publish succeeds
    const pub = await demo.mutateSharedTemplate("demo-tpl-msg-1", "publish");
    expect(pub.accepted).toBe(true);
    expect(pub.message?.metadata?.cardState).toBe("published");

    // Idempotent import returns same botId
    const imp1 = await demo.mutateSharedTemplate("demo-tpl-msg-1", "import", "demo-import-001");
    const imp2 = await demo.mutateSharedTemplate("demo-tpl-msg-1", "import", "demo-import-001");
    expect(imp1.botId).toBeTruthy();
    expect(imp2.botId).toBe(imp1.botId);

    // Unpublish blocks further imports
    const unpub = await demo.mutateSharedTemplate("demo-tpl-msg-1", "unpublish");
    expect(unpub.message?.metadata?.cardState).toBe("unpublished");
    await expect(
      demo.mutateSharedTemplate("demo-tpl-msg-1", "import", "demo-import-002"),
    ).rejects.toThrow(/unpublished/);
  });
});
