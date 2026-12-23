import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { TooltipProvider } from "../components/ui";
import { PluginsView } from "../features/workspace/PluginsView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

describe("Plugin market detail pages (OutcomeGo-style layout)", () => {
  it("shows description, install steps and an information card for an uninstalled plugin", async () => {
    const api = new DemoWorkspaceApi("personal");
    render(
      <TooltipProvider>
        <PluginsView api={api} isEnterprise={false} enterprisePaused={false} />
      </TooltipProvider>,
    );

    fireEvent.click(await screen.findByRole("button", { name: /地图出行/ }));
    fireEvent.click(await screen.findByRole("button", { name: "OpenStreetMap 地图" }));

    const panel = await screen.findByTestId("plugin-detail-panel");
    expect(within(panel).getByTestId("plugin-detail-description")).toBeInTheDocument();
    expect(within(panel).getByText("安装步骤")).toBeInTheDocument();
    expect(within(panel).getByTestId("plugin-detail-steps").querySelectorAll("li").length).toBe(3);

    const info = within(panel).getByTestId("plugin-detail-info");
    for (const label of ["作者", "授权方式", "分类", "工具", "技能", "版本", "ID"]) {
      expect(within(info).getByText(label)).toBeInTheDocument();
    }
    expect(within(panel).getByText("信息")).toBeInTheDocument();
    expect(within(panel).getByTestId("plugin-detail-author")).toHaveTextContent("BotSeat");
    expect(within(info).getByText("BotSeat")).toBeInTheDocument();
    // The old four-up stat strip is gone.
    expect(panel.querySelector(".bs-plugin-stats")).toBeNull();
    expect(within(panel).getByRole("button", { name: "安装" })).toBeInTheDocument();
  });

  it("renders the online app install page with steps, provider setup and info, and installs from the header", async () => {
    const api = new DemoWorkspaceApi("personal");
    render(
      <TooltipProvider>
        <PluginsView api={api} isEnterprise={false} enterprisePaused={false} initialView="explore" />
      </TooltipProvider>,
    );

    fireEvent.click(await screen.findByText("搜索、阅读和整理你的 Notion 笔记与知识库页面。"));
    const page = await screen.findByTestId("online-app-detail");
    expect(within(page).getByTestId("online-app-back")).toHaveTextContent("在线市场");
    expect(within(page).getByTestId("online-app-steps").querySelectorAll("li").length).toBe(3);
    expect(within(page).getByTestId("online-app-fields")).toBeInTheDocument();
    const info = within(page).getByTestId("online-app-info");
    for (const label of ["来源", "版本", "安装方式", "服务地址", "ID"]) {
      expect(within(info).getByText(label)).toBeInTheDocument();
    }

    // Required key missing -> header install button stays disabled until it is filled in.
    const install = within(page).getByRole("button", { name: "安装" });
    expect(install).toBeDisabled();
    fireEvent.change(within(page).getByLabelText(/Notion API Key/), {
      target: { value: "secret_test" },
    });
    await waitFor(() => expect(install).toBeEnabled());
  });
});
