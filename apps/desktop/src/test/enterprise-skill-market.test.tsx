import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui/Tooltip";
import { PluginsView } from "../features/workspace/PluginsView";
import { fakeEnterpriseApi } from "./enterprise-fixtures";

afterEach(() => vi.restoreAllMocks());

describe("PluginsView skill market entry", () => {
  function makePluginApi(extraRoutes: Record<string, unknown> = {}) {
    const fake = fakeEnterpriseApi({
      "GET /api/enterprise/skills/catalog": {
        catalog: {
          items: [{ id: "skill-fin", name: "Finance Audit", description: "Audit checklist", version: "1.0.0" }],
        },
        installed: [],
      },
      ...extraRoutes,
    });
    return {
      ...fake,
      api: {
        ...fake.api,
        getPluginCenter: vi.fn().mockResolvedValue({ plugins: [] }),
        listPluginSkills: vi.fn().mockResolvedValue([
          {
            id: "s1",
            botId: null,
            slug: "fin-audit",
            name: "Finance Audit",
            description: "Audit checklist",
            body: "# Audit",
            sourcePluginId: "enterprise_skill:skill-fin",
            createdAt: "2026-12-31T00:00:00Z",
            updatedAt: "2026-12-31T00:00:00Z",
          },
        ]),
      },
    };
  }

  it("places Enterprise Skill Market right below BotSeat Plugins in card grid without installed section, and shows installed enterprise skills in My Skills with Enterprise tag", async () => {
    const { api, find } = makePluginApi({
      "GET /api/enterprise/skills/catalog": {
        catalog: {
          items: [
            { id: "skill-fin", name: "Finance Audit", description: "Audit checklist", version: "1.0.0" },
          ],
        },
        installed: [
          {
            id: "inst-1",
            asset_kind: "skill",
            asset_key: "skill-fin",
            asset_version: "1.0.0",
            policy_status: "active",
            metadata: { name: "Finance Audit" },
          },
        ],
      },
    });
    render(
      <TooltipProvider>
        <PluginsView api={api as never} locale="zh-CN" isEnterprise enterprisePaused={false} bots={[]} />
      </TooltipProvider>,
    );
    const allBtn = await screen.findByTestId("plugin-nav-all");
    const skillMarketBtn = screen.getByTestId("plugin-nav-skill-market");
    expect(skillMarketBtn).toHaveTextContent("企业技能市场");
    expect(allBtn.nextElementSibling).toBe(skillMarketBtn);

    fireEvent.click(skillMarketBtn);
    await screen.findByTestId("enterprise-skill-market-grid");
    const card = await screen.findByTestId("catalog-skill-skill-fin");
    expect(card).toHaveTextContent("Finance Audit");
    expect(screen.getByTestId("catalog-skill-enterprise-tag-skill-fin")).toHaveTextContent("企业");
    // Installed section is NOT rendered inside Enterprise Skill Market (unified in My -> Skills)
    expect(screen.queryByTestId("installed-skill-skill-fin")).toBeNull();
    expect(find("GET", "/api/enterprise/skills/catalog").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByTestId("plugin-nav-skills"));
    expect(await screen.findByTestId("skill-enterprise-tag-s1")).toHaveTextContent("企业");
  });

  it("hides Skill Market in personal spaces", async () => {
    const { api } = makePluginApi();
    render(
      <TooltipProvider>
        <PluginsView api={api as never} locale="zh-CN" isEnterprise={false} enterprisePaused={false} bots={[]} />
      </TooltipProvider>,
    );
    await screen.findByTestId("plugin-nav-all");
    expect(screen.queryByTestId("plugin-nav-skill-market")).toBeNull();
  });
});
