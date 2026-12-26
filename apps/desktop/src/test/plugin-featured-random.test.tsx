import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { PluginsView, pickRandomPluginIds } from "../features/workspace/PluginsView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { PluginItem } from "../lib/types";

function makePlugin(id: string): PluginItem {
  return {
    id,
    name: `Plugin ${id}`,
    source: "marketplace",
    description: `Desc ${id}`,
    installed: false,
    connected: false,
    authKind: "none",
    version: "1.0.0",
    category: "developer",
    featured: false,
  };
}

describe("Plugin Center random featured recommendations", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("samples up to 6 unique plugin IDs without duplicates", () => {
    const nine = Array.from({ length: 9 }, (_, idx) => makePlugin(`p${idx}`));
    const first = pickRandomPluginIds(nine, 6, () => 0);
    const reversed = pickRandomPluginIds(nine, 6, () => 0.999999);

    expect(first).toEqual(["p0", "p1", "p2", "p3", "p4", "p5"]);
    expect(reversed).toHaveLength(6);
    expect(new Set(reversed).size).toBe(6);
    expect(reversed).not.toEqual(first);

    const three = nine.slice(0, 3);
    const small = pickRandomPluginIds(three, 6, () => 0.5);
    expect(small).toHaveLength(3);
    expect(new Set(small).size).toBe(3);
  });

  it("renders 6 random hero cards, excludes them from category sections below, stays stable on install, and refreshes when re-selecting Featured", async () => {
    const randomSpy = vi.spyOn(Math, "random").mockReturnValue(0.999999);
    const api = new DemoWorkspaceApi("personal");
    const center = await api.getPluginCenter();

    const { container } = render(
      <TooltipProvider>
        <PluginsView api={api} isEnterprise={false} enterprisePaused={false} />
      </TooltipProvider>,
    );

    await waitFor(() => {
      expect(container.querySelectorAll(".bs-plugin-hero-grid .bs-plugin-hero")).toHaveLength(6);
    });

    const getHeroNames = () =>
      Array.from(container.querySelectorAll<HTMLElement>(".bs-plugin-hero-grid .bs-plugin-hero")).map(
        (el) => el.getAttribute("aria-label") ?? "",
      );
    const getCategoryNames = () =>
      Array.from(container.querySelectorAll<HTMLElement>(".bs-plugin-section .bs-plugin-card")).map(
        (el) => el.getAttribute("aria-label") ?? "",
      );

    const initialHeroes = getHeroNames();
    const initialCategoryCards = getCategoryNames();

    // 6 distinct cards in hero grid, including non-statically-featured items (e.g. OpenStreetMap).
    expect(initialHeroes).toHaveLength(6);
    expect(new Set(initialHeroes).size).toBe(6);
    expect(initialHeroes).toContain("OpenStreetMap 地图");

    // No hero plugin is duplicated in the category sections below, and all catalog items remain visible.
    for (const name of initialHeroes) {
      expect(initialCategoryCards).not.toContain(name);
    }
    expect(initialHeroes.length + initialCategoryCards.length).toBe(center.plugins.length);

    // Installing a zero-config plugin in the hero grid keeps the 6 hero cards in place without reshuffling.
    randomSpy.mockReturnValue(0);
    const osmHero = screen.getByRole("button", { name: "OpenStreetMap 地图" });
    fireEvent.click(within(osmHero).getByRole("button", { name: "安装" }));
    await waitFor(() => expect(within(osmHero).getByText("已连接")).toBeInTheDocument());
    expect(getHeroNames()).toEqual(initialHeroes);

    // Clicking "精选推荐" again picks a fresh random set of 6 plugins.
    fireEvent.click(screen.getByRole("button", { name: "精选推荐" }));
    await waitFor(() => {
      expect(getHeroNames()).not.toEqual(initialHeroes);
    });
    expect(getHeroNames()).toHaveLength(6);
  });
});
