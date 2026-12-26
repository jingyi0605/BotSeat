import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { PluginsView } from "../features/workspace/PluginsView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

function renderExplore(api: DemoWorkspaceApi) {
  return render(
    <TooltipProvider>
      <PluginsView api={api} isEnterprise={false} enterprisePaused={false} initialView="explore" />
    </TooltipProvider>,
  );
}

/** Result cards only: the "Slack" quick-search chip shares the same accessible name. */
function resultCards(name: string): HTMLElement[] {
  return screen
    .queryAllByRole("button", { name })
    .filter((el) => el.classList.contains("bs-plugin-card"));
}

async function search(text: string) {
  const input = await screen.findByLabelText(/搜索想用的应用/);
  fireEvent.change(input, { target: { value: text } });
  fireEvent.keyDown(input, { key: "Enter" });
}

describe("Online market — ModelScope (Chinese) source", () => {
  it("finds a Chinese-named app, resolves its recipe lazily, prefills plain defaults and installs", async () => {
    const api = new DemoWorkspaceApi("personal");
    const detailSpy = vi.spyOn(api, "getOnlineDirectoryApp");
    const installSpy = vi.spyOn(api, "installOnlineApp");
    renderExplore(api);

    await search("思源");
    const card = await screen.findByRole("button", { name: "思源笔记 MCP" });
    // List cards from ModelScope have no resolved install kind yet, so only the source is shown.
    expect(within(card).getByText("魔搭社区")).toBeInTheDocument();
    expect(within(card).queryByText("本地运行包")).toBeNull();
    expect(detailSpy).not.toHaveBeenCalled();

    fireEvent.click(card);
    const page = await screen.findByTestId("online-app-detail");
    await within(page).findByTestId("online-app-fields");
    expect(detailSpy).toHaveBeenCalledWith("modelscope:ZHiZhi01/SiYuanMCPServer");

    // Plain defaults are prefilled; the secret token is not.
    expect(within(page).getByDisplayValue("127.0.0.1")).toBeInTheDocument();
    expect(within(page).getByDisplayValue("6806")).toBeInTheDocument();
    const token = within(page).getByLabelText(/Siyuan Token/);
    expect(token).toHaveValue("");

    // Needs both the token and the local-run confirmation before install is enabled.
    const install = within(page).getByRole("button", { name: "安装" });
    expect(install).toBeDisabled();
    fireEvent.change(token, { target: { value: "tok-123" } });
    expect(install).toBeDisabled();
    fireEvent.click(within(page).getByRole("switch", { name: /允许在服务器上运行/ }));
    await waitFor(() => expect(install).toBeEnabled());

    fireEvent.click(install);
    await waitFor(() => expect(installSpy).toHaveBeenCalledTimes(1));
    const input = installSpy.mock.calls[0][0];
    expect(input.app.installKind).toBe("local_package");
    expect(input.app.needsDetail).toBe(false);
    expect(input.confirmLocalPackage).toBe(true);
    expect(input.values).toMatchObject({
      "env:SIYUAN_HOST": "127.0.0.1",
      "env:SIYUAN_PORT": "6806",
      "env:SIYUAN_TOKEN": "tok-123",
    });
  });

  it("shows a failure notice but keeps results when one source is down", async () => {
    const api = new DemoWorkspaceApi("personal");
    const real = api.getOnlineDirectory.bind(api);
    vi.spyOn(api, "getOnlineDirectory").mockImplementation(async (params) => ({
      ...(await real(params)),
      failedSources: ["mcp_registry"],
    }));
    renderExplore(api);

    const notice = await screen.findByTestId("online-failed-sources");
    expect(notice).toHaveTextContent("部分数据源暂时无法访问");
    expect(notice).toHaveTextContent("MCP Registry");
    // Results from the healthy sources are still listed.
    expect(await screen.findByRole("button", { name: "思源笔记 MCP" })).toBeInTheDocument();
  });

  it("explains an app without a runnable recipe instead of offering install", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getOnlineDirectoryApp").mockImplementation(async (id) => {
      const page = await api.getOnlineDirectory({ q: "高德" });
      const card = page.items.find((a) => a.id === id)!;
      return { ...card, needsDetail: false, installKind: "unsupported", fields: [] };
    });
    renderExplore(api);

    await search("高德");
    fireEvent.click(await screen.findByRole("button", { name: "高德地图" }));
    const page = await screen.findByTestId("online-app-detail");
    expect(await within(page).findByTestId("online-app-unsupported")).toHaveTextContent(
      "暂不支持一键安装",
    );
    expect(within(page).getByRole("button", { name: "安装" })).toBeDisabled();
    expect(within(page).queryByTestId("online-app-steps")).toBeNull();
  });

  it("surfaces a detail-load failure and keeps install disabled", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getOnlineDirectoryApp").mockRejectedValue(new Error("upstream 503"));
    renderExplore(api);

    await search("思源");
    fireEvent.click(await screen.findByRole("button", { name: "思源笔记 MCP" }));
    const page = await screen.findByTestId("online-app-detail");
    expect(await within(page).findByText("读取安装方式失败，请稍后重试")).toBeInTheDocument();
    expect(within(page).getByText("upstream 503")).toBeInTheDocument();
    expect(within(page).getByRole("button", { name: "安装" })).toBeDisabled();
  });

  it("shows a floating spinning overlay and dims stale results while searching again", async () => {
    const api = new DemoWorkspaceApi("personal");
    const real = api.getOnlineDirectory.bind(api);
    let releaseSearch: (() => void) | null = null;
    vi.spyOn(api, "getOnlineDirectory").mockImplementation(async (params) => {
      if (params?.q === "思源") {
        await new Promise<void>((resolve) => {
          releaseSearch = resolve;
        });
      }
      return real(params);
    });
    renderExplore(api);

    // Wait for initial browse items to render so the grid is populated.
    await screen.findByRole("button", { name: "Context7 Docs" });
    expect(screen.queryByTestId("online-search-overlay")).toBeNull();

    // Start a new search while stale results are on screen.
    await search("思源");
    const overlay = await screen.findByTestId("online-search-overlay");
    expect(overlay).toHaveTextContent("正在搜索在线应用…");
    expect(overlay.querySelector(".bs-spinner")).not.toBeNull();
    expect(overlay.closest(".bs-explore-results")).toHaveAttribute("data-searching", "true");

    // Once the search settles, the overlay clears and new results replace the old ones.
    releaseSearch!();
    await screen.findByRole("button", { name: "思源笔记 MCP" });
    await waitFor(() => expect(screen.queryByTestId("online-search-overlay")).toBeNull());
  });
});

describe("Online market — Pipedream / Composio discovered before any account exists", () => {
  it("lists them from the offline snapshot and only asks for credentials when adding", async () => {
    const api = new DemoWorkspaceApi("personal");
    const saveSpy = vi.spyOn(api, "saveManagedCatalogConfig");
    const installSpy = vi.spyOn(api, "installOnlineApp");
    renderExplore(api);

    await search("slack");
    await waitFor(() => expect(resultCards("Slack")).toHaveLength(2));
    const cards = resultCards("Slack");
    // Searching never asked for or saved any credential.
    expect(saveSpy).not.toHaveBeenCalled();

    const pipedreamCard = cards.find((c) => within(c).queryByText("Pipedream"))!;
    fireEvent.click(pipedreamCard);
    const page = await screen.findByTestId("online-app-detail");
    const platform = await within(page).findByTestId("online-app-platform");
    expect(platform).toHaveTextContent("Pipedream 账号");

    const install = within(page).getByRole("button", { name: "安装" });
    expect(install).toBeDisabled();
    fireEvent.change(within(platform).getByLabelText(/Project ID/), { target: { value: "proj_1" } });
    fireEvent.change(within(platform).getByLabelText(/Client ID/), { target: { value: "cid" } });
    expect(install).toBeDisabled();
    fireEvent.change(within(platform).getByLabelText(/Client Secret/), {
      target: { value: "csecret" },
    });
    await waitFor(() => expect(install).toBeEnabled());

    fireEvent.click(install);
    await waitFor(() => expect(installSpy).toHaveBeenCalledTimes(1));
    expect(saveSpy).toHaveBeenCalledWith({
      pipedream: { projectId: "proj_1", clientId: "cid", clientSecret: "csecret" },
    });
    // Credentials are stored before the app is installed.
    expect(saveSpy.mock.invocationCallOrder[0]).toBeLessThan(
      installSpy.mock.invocationCallOrder[0],
    );
  });

  it("skips the credential form once the platform account is already connected", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.saveManagedCatalogConfig({
      composio: { mode: "personal_mcp", apiKey: "ck_demo" },
    });
    renderExplore(api);

    await search("slack");
    await waitFor(() => expect(resultCards("Slack")).toHaveLength(2));
    fireEvent.click(resultCards("Slack").find((c) => within(c).queryByText("Composio"))!);
    const page = await screen.findByTestId("online-app-detail");
    await within(page).findByTestId("online-app-steps");
    expect(within(page).queryByTestId("online-app-platform")).toBeNull();
    expect(within(page).getByRole("button", { name: "安装" })).toBeEnabled();
  });

  it("tracks installed status per Composio app so installing one does not lock out others", async () => {
    const api = new DemoWorkspaceApi("personal");
    await api.saveManagedCatalogConfig({
      composio: { mode: "personal_mcp", apiKey: "ck_demo" },
    });
    renderExplore(api);

    await search("slack");
    await waitFor(() => expect(resultCards("Slack")).toHaveLength(2));
    fireEvent.click(resultCards("Slack").find((c) => within(c).queryByText("Composio"))!);
    const page = await screen.findByTestId("online-app-detail");
    const installBtn = within(page).getByRole("button", { name: "安装" });
    await waitFor(() => expect(installBtn).toBeEnabled());
    fireEvent.click(installBtn);

    // Return to Explore and search another Composio app (Notion): it must remain installable.
    const nav = await screen.findByRole("navigation", { name: "插件中心" });
    fireEvent.click(within(nav).getByRole("button", { name: /在线市场/ }));
    await search("notion");
    await waitFor(() =>
      expect(resultCards("Notion").some((c) => within(c).queryByText("Composio"))).toBe(true),
    );
    const composioNotion = resultCards("Notion").find((c) => within(c).queryByText("Composio"))!;
    expect(within(composioNotion).queryByText("已安装")).toBeNull();
    fireEvent.click(composioNotion);
    const notionPage = await screen.findByTestId("online-app-detail");
    await waitFor(() =>
      expect(within(notionPage).getByRole("button", { name: "安装" })).toBeEnabled(),
    );
  });
});

/** jsdom in this setup exposes no `localStorage`; install a small in-memory one. */
function installFakeLocalStorage() {
  const store = new Map<string, string>();
  const fake: Storage = {
    get length() {
      return store.size;
    },
    clear: () => store.clear(),
    getItem: (key) => store.get(key) ?? null,
    key: (index) => Array.from(store.keys())[index] ?? null,
    removeItem: (key) => void store.delete(key),
    setItem: (key, value) => void store.set(key, String(value)),
  };
  Object.defineProperty(window, "localStorage", { value: fake, configurable: true });
}

describe("Online market — cached app count", () => {
  beforeEach(() => {
    installFakeLocalStorage();
  });

  it("shows the total in the sidebar and a clickable subtitle number with a per-source popover", async () => {
    const api = new DemoWorkspaceApi("personal");
    renderExplore(api);

    // 3120 + 13623 + 18 + 3218 + 2315 = 22294 (the demo adapter's fixed per-source counts).
    const nav = await screen.findByRole("navigation", { name: "插件中心" });
    await waitFor(() => expect(within(nav).getByText("22,294")).toBeInTheDocument());
    expect(within(nav).getByRole("button", { name: /在线市场/ })).toHaveTextContent("22,294");

    expect(screen.getByText(/直接搜索并接入全网超过 10 万个公开应用，点击应用按指引完成安装，当前应用数量：/)).toBeInTheDocument();
    const link = screen.getByRole("button", { name: /查看各数据源提供的应用数量/ });
    expect(link).toHaveTextContent("22,294 个");
    expect(screen.queryByTestId("online-stats-popover")).toBeNull();

    fireEvent.click(link);
    const pop = await screen.findByTestId("online-stats-popover");
    expect(within(pop).getByText("MCP Registry").nextSibling).toHaveTextContent("3,120");
    expect(within(pop).getByText("魔搭社区").nextSibling).toHaveTextContent("13,623");
    expect(within(pop).getByText("GitHub 社区").nextSibling).toHaveTextContent("18");
    expect(within(pop).getByText("Pipedream").nextSibling).toHaveTextContent("3,218");
    expect(within(pop).getByText("Composio").nextSibling).toHaveTextContent("2,315");
    expect(within(pop).getByText("合计").nextSibling).toHaveTextContent("22,294");
    expect(within(pop).getByText(/同一应用可能被多个数据源同时收录/)).toBeInTheDocument();
    expect(link).toHaveAttribute("aria-expanded", "true");

    // Escape and outside clicks dismiss only the popover.
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByTestId("online-stats-popover")).toBeNull());
    fireEvent.click(link);
    await screen.findByTestId("online-stats-popover");
    fireEvent.pointerDown(document.body);
    await waitFor(() => expect(screen.queryByTestId("online-stats-popover")).toBeNull());
  });

  it("keeps the cached count visible when the server cannot be reached", async () => {
    window.localStorage.setItem(
      "botseat.onlineDirectoryStats.v1",
      JSON.stringify({
        total: 4321,
        sources: [{ source: "modelscope", count: 4321 }],
        updatedAt: "2026-12-22T08:00:00Z",
      }),
    );
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getOnlineDirectoryStats").mockRejectedValue(new Error("offline"));
    renderExplore(api);

    const nav = await screen.findByRole("navigation", { name: "插件中心" });
    expect(within(nav).getByText("4,321")).toBeInTheDocument();
  });

  it("hides a first-ever count while it is still being computed, then shows it and caches it", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const api = new DemoWorkspaceApi("personal");
      const spy = vi.spyOn(api, "getOnlineDirectoryStats");
      spy.mockResolvedValueOnce({
        total: 16841,
        sources: [
          { source: "mcp_registry", count: null },
          { source: "modelscope", count: 13623 },
          { source: "pipedream", count: 3218 },
          { source: "composio", count: null },
        ],
        updatedAt: null,
        refreshing: true,
      });
      renderExplore(api);

      const nav = await screen.findByRole("navigation", { name: "插件中心" });
      await waitFor(() => expect(spy).toHaveBeenCalledTimes(1));
      expect(within(nav).queryByText("16,841")).toBeNull();
      expect(screen.queryByText(/当前应用数量/)).toBeNull();

      await vi.advanceTimersByTimeAsync(5000);
      await waitFor(() => expect(within(nav).getByText("22,294")).toBeInTheDocument());
      expect(spy).toHaveBeenCalledTimes(2);
      expect(JSON.parse(window.localStorage.getItem("botseat.onlineDirectoryStats.v1") ?? "{}").total).toBe(22294);
    } finally {
      vi.useRealTimers();
    }
  });

  it("marks a source that has not been counted yet instead of showing a wrong number", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getOnlineDirectoryStats").mockResolvedValue({
      total: 18000,
      sources: [
        { source: "mcp_registry", count: null },
        { source: "modelscope", count: 13623 },
        { source: "pipedream", count: 2300 },
        { source: "composio", count: 2077 },
      ],
      updatedAt: "2026-12-22T08:00:00Z",
      refreshing: true,
    });
    renderExplore(api);

    fireEvent.click(await screen.findByRole("button", { name: /查看各数据源提供的应用数量/ }));
    const pop = await screen.findByTestId("online-stats-popover");
    expect(within(pop).getByText("MCP Registry").nextSibling).toHaveTextContent("统计中…");
  });

  it("shows a dash instead of Counting when a source is missing and no refresh is running", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getOnlineDirectoryStats").mockResolvedValue({
      total: 18000,
      sources: [
        { source: "mcp_registry", count: null },
        { source: "modelscope", count: 13623 },
        { source: "pipedream", count: 2300 },
        { source: "composio", count: 2077 },
      ],
      updatedAt: "2026-12-22T08:00:00Z",
      refreshing: false,
    });
    renderExplore(api);

    fireEvent.click(await screen.findByRole("button", { name: /查看各数据源提供的应用数量/ }));
    const pop = await screen.findByTestId("online-stats-popover");
    expect(within(pop).getByText("MCP Registry").nextSibling).toHaveTextContent("—");
  });

  it("displays a plus suffix for capped sources (100,000+), total, subtitle and sidebar badge", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getOnlineDirectoryStats").mockResolvedValue({
      total: 119157,
      capped: true,
      sources: [
        { source: "mcp_registry", count: 100000, capped: true },
        { source: "modelscope", count: 13624, capped: false },
        { source: "pipedream", count: 3218, capped: false },
        { source: "composio", count: 2315, capped: false },
      ],
      updatedAt: "2026-12-23T15:17:42Z",
      refreshing: false,
    });
    renderExplore(api);

    const nav = await screen.findByRole("navigation", { name: "插件中心" });
    await waitFor(() => expect(within(nav).getByText("119,157+")).toBeInTheDocument());

    const link = screen.getByRole("button", { name: /查看各数据源提供的应用数量/ });
    expect(link).toHaveTextContent("119,157+ 个");

    fireEvent.click(link);
    const pop = await screen.findByTestId("online-stats-popover");
    expect(within(pop).getByText("MCP Registry").nextSibling).toHaveTextContent("100,000+");
    expect(within(pop).getByText("魔搭社区").nextSibling).toHaveTextContent("13,624");
    expect(within(pop).getByText("合计").nextSibling).toHaveTextContent("119,157+");
  });

  it("infers 100,000+ for legacy cached responses that omit the capped flag", async () => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "getOnlineDirectoryStats").mockResolvedValue({
      total: 119157,
      sources: [
        { source: "mcp_registry", count: 100000 },
        { source: "modelscope", count: 13624 },
        { source: "pipedream", count: 3218 },
        { source: "composio", count: 2315 },
      ],
      updatedAt: "2026-12-23T14:53:38Z",
      refreshing: false,
    });
    renderExplore(api);

    const nav = await screen.findByRole("navigation", { name: "插件中心" });
    await waitFor(() => expect(within(nav).getByText("119,157+")).toBeInTheDocument());
    const link = screen.getByRole("button", { name: /查看各数据源提供的应用数量/ });
    expect(link).toHaveTextContent("119,157+ 个");
    fireEvent.click(link);
    const pop = await screen.findByTestId("online-stats-popover");
    expect(within(pop).getByText("MCP Registry").nextSibling).toHaveTextContent("100,000+");
    expect(within(pop).getByText("合计").nextSibling).toHaveTextContent("119,157+");
  });

  it("discovers GitHub community (botseat-plugin topic) plugins, resolves detail, requires confirm for stdio, and installs", async () => {
    const api = new DemoWorkspaceApi("personal");
    const detailSpy = vi.spyOn(api, "getOnlineDirectoryApp");
    const installSpy = vi.spyOn(api, "installOnlineApp");
    renderExplore(api);

    await search("weather");
    const card = await screen.findByRole("button", { name: "社区天气助手" });
    expect(within(card).getByText("GitHub 社区")).toBeInTheDocument();

    fireEvent.click(card);
    const page = await screen.findByTestId("online-app-detail");
    await within(page).findByTestId("online-app-fields");
    expect(detailSpy).toHaveBeenCalledWith("github:botseat-community/weather-helper");
    expect(within(page).getByDisplayValue("Shanghai")).toBeInTheDocument();

    const install = within(page).getByRole("button", { name: "安装" });
    expect(install).toBeDisabled();
    fireEvent.click(within(page).getByRole("switch", { name: /允许在服务器上运行/ }));
    await waitFor(() => expect(install).toBeEnabled());

    fireEvent.click(install);
    await waitFor(() => expect(installSpy).toHaveBeenCalledTimes(1));
    const input = installSpy.mock.calls[0][0];
    expect(input.app.source).toBe("github_community");
    expect(input.app.installKind).toBe("github_package");
    expect(input.confirmLocalPackage).toBe(true);
  });
});

describe("Plugin Center — BotSeat Plugins, third-party badges, release gating, and Plugin Source Settings", () => {
  it("renames All Plugins to BotSeat Plugins, shows third-party plugins directly with logo badge and third-party description, hides Develop Plugins in release, removes sidebar Plugin Sources, and opens unified Plugin Source Settings", async () => {
    const api = new DemoWorkspaceApi("personal");
    render(
      <TooltipProvider>
        <PluginsView
          api={api}
          isEnterprise={false}
          enterprisePaused={false}
          initialView="all"
          showDevelopPlugins={false}
        />
      </TooltipProvider>,
    );

    const nav = await screen.findByRole("navigation", { name: "插件中心" });
    // 1. Renamed to "BotSeat 插件"
    expect(within(nav).getByRole("button", { name: /BotSeat 插件/ })).toBeInTheDocument();
    expect(within(nav).queryByRole("button", { name: /全部插件/ })).toBeNull();

    // 2. "开发插件" is hidden in release mode (`showDevelopPlugins={false}`)
    expect(within(nav).queryByRole("button", { name: /开发插件/ })).toBeNull();

    // 3. "插件来源" is removed from the sidebar rail
    expect(within(nav).queryByRole("button", { name: /^插件来源$/ })).toBeNull();

    // 1b. Third-party plugin appears directly in "BotSeat 插件" with upper-right logo badge & description declaration
    const thirdPartySection = await screen.findByTestId("botseat-third-party-section");
    const card = within(thirdPartySection).getByTestId(
      "community-plugin-card-github:botseat-community/weather-helper",
    );
    expect(within(card).getByTestId("third-party-logo-badge")).toHaveTextContent("第三方");
    expect(card).toHaveTextContent(/第三方插件/);

    // 4. Bottom button is "插件源设置" and supports 插件源 / MCP / OpenAPI / Pipedream / Composio
    const settingsBtn = within(nav).getByRole("button", { name: /插件源设置/ });
    expect(within(nav).queryByRole("button", { name: /手动添加/ })).toBeNull();
    fireEvent.click(settingsBtn);

    const dialog = await screen.findByRole("dialog", { name: "插件源设置" });
    expect(within(dialog).getByRole("radio", { name: "插件源" })).toBeInTheDocument();
    expect(within(dialog).getByRole("radio", { name: "MCP" })).toBeInTheDocument();
    expect(within(dialog).getByRole("radio", { name: "OpenAPI" })).toBeInTheDocument();
    expect(within(dialog).getByRole("radio", { name: "Pipedream" })).toBeInTheDocument();
    expect(within(dialog).getByRole("radio", { name: "Composio" })).toBeInTheDocument();
    expect(await within(dialog).findByTestId("plugin-sources")).toBeInTheDocument();
  });

  it("shows Develop Plugins in dev mode (`showDevelopPlugins={true}`)", async () => {
    const api = new DemoWorkspaceApi("personal");
    (api as { importPluginFiles?: unknown }).importPluginFiles = vi.fn();
    render(
      <TooltipProvider>
        <PluginsView
          api={api}
          isEnterprise={false}
          enterprisePaused={false}
          initialView="all"
          showDevelopPlugins={true}
        />
      </TooltipProvider>,
    );
    const nav = await screen.findByRole("navigation", { name: "插件中心" });
    expect(within(nav).getByRole("button", { name: /开发插件/ })).toBeInTheDocument();
  });
});
