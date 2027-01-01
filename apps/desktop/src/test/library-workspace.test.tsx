import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { LibraryView } from "../features/workspace/LibraryView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";

function installMemoryLocalStorage() {
  const store = new Map<string, string>();
  const mockStorage: Storage = {
    get length() {
      return store.size;
    },
    clear() {
      store.clear();
    },
    getItem(key: string) {
      return store.get(key) ?? null;
    },
    key(index: number) {
      return [...store.keys()][index] ?? null;
    },
    removeItem(key: string) {
      store.delete(key);
    },
    setItem(key: string, value: string) {
      store.set(key, String(value));
    },
  };
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: mockStorage,
  });
}

describe("LibraryWorkspace", () => {
  beforeEach(() => {
    installMemoryLocalStorage();
  });

  it("renders scope tabs, tag facets, list/grid toggle, recent files, and bot preferences", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    const onPreviewDocument = vi.fn();

    const { container } = render(
      <TooltipProvider>
        <OutcomesView
          api={api}
          enterprisePaused={false}
          initialTab="library"
          library={
            <LibraryView
              api={api}
              bots={bootstrap.bots}
              accountName="jackson"
              enterprisePaused={false}
              onPreviewDocument={onPreviewDocument}
            />
          }
        />
      </TooltipProvider>,
    );

    const nav = screen.getByLabelText("资料库导航");
    const main = screen.getByRole("main");

    expect(screen.getByRole("heading", { level: 1, name: "资料库" })).toBeVisible();
    expect(nav.closest(".go-page")).toContainElement(main);

    // 1. Initial list view shows seeded items with formatted byte sizes and FileGlyphs
    await within(main).findByText("Q4-交付验收报告.pdf");
    expect(within(main).getByText("营收汇总与预算核算.xlsx")).toBeInTheDocument();
    expect(within(main).getByText("2027-供应商框架协议模板.docx")).toBeInTheDocument();
    expect(container.querySelectorAll(".bs-file-glyph").length).toBeGreaterThanOrEqual(3);
    expect(within(main).getByText("2.4MB")).toBeInTheDocument();
    expect(within(main).getByText("186kB")).toBeInTheDocument();

    // 2. Scope filtering (My sent vs All)
    fireEvent.click(within(nav).getByRole("button", { name: /我发送的/ }));
    await waitFor(() => {
      expect(within(main).queryByText("Q4-交付验收报告.pdf")).toBeNull();
    });
    expect(within(main).getByText("2027-供应商框架协议模板.docx")).toBeInTheDocument();
    expect(within(main).getByText("jackson")).toBeInTheDocument();
    expect(within(main).getByText("JA")).toBeInTheDocument();

    // Back to All
    fireEvent.click(within(nav).getByRole("button", { name: /全部/ }));
    await within(main).findByText("Q4-交付验收报告.pdf");

    // 3. Tag facet filtering ("电子表格") and reset ("不限")
    fireEvent.click(within(main).getByRole("button", { name: /电子表格/ }));
    await waitFor(() => {
      expect(within(main).queryByText("Q4-交付验收报告.pdf")).toBeNull();
    });
    expect(within(main).getByText("营收汇总与预算核算.xlsx")).toBeInTheDocument();
    fireEvent.click(within(main).getByRole("button", { name: "不限" }));
    await within(main).findByText("Q4-交付验收报告.pdf");

    // 4. Grid view toggle persists preference
    fireEvent.click(within(main).getByRole("button", { name: "网格视图" }));
    expect(container.querySelector(".library-grid-view")).not.toBeNull();
    expect(localStorage.getItem("botseat.library.viewMode")).toBe("grid");
    fireEvent.click(within(main).getByRole("button", { name: "列表视图" }));
    expect(container.querySelector(".library-list-view")).not.toBeNull();

    // 5. The recent files strip remembers its visibility without hiding scopes.
    const recent = within(nav).getByRole("button", { name: "最近" });
    expect(recent).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(recent);
    expect(within(nav).getByRole("region", { name: "最近" })).toBeInTheDocument();
    expect(localStorage.getItem("botseat.library.sidebarCollapsed")).toBe("0");
    fireEvent.click(recent);
    expect(within(nav).queryByRole("region", { name: "最近" })).toBeNull();
    expect(localStorage.getItem("botseat.library.sidebarCollapsed")).toBe("1");
    expect(within(nav).getByRole("button", { name: "全部", pressed: true })).toBeVisible();

    // 6. Bot filter popover: hide Atlas attachments & restore all bots
    fireEvent.click(within(main).getByRole("button", { name: "机器人筛选" }));
    const hideAtlasBtn = await screen.findByRole("button", {
      name: "不显示「项目管家 Atlas」的附件",
    });
    fireEvent.click(hideAtlasBtn);
    await waitFor(() => {
      expect(within(main).queryByText("营收汇总与预算核算.xlsx")).toBeNull();
    });
    const showAllBtn = await screen.findByRole("button", { name: "显示全部机器人" });
    fireEvent.click(showAllBtn);
    await within(main).findByText("营收汇总与预算核算.xlsx");

    // 7. Clicking an item previews it
    fireEvent.click(within(main).getByText("2027-供应商框架协议模板.docx"));
    await waitFor(() => expect(onPreviewDocument).toHaveBeenCalled());

    // 8. Reopening the tab restores the files and the recent strip preference.
    fireEvent.click(screen.getByRole("button", { name: "日历" }));
    expect(screen.getByRole("heading", { level: 1, name: "日历" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "资料库" }));
    await within(screen.getByRole("main")).findByText("2027-供应商框架协议模板.docx");
    expect(screen.getByRole("button", { name: "最近" })).toHaveAttribute("aria-expanded", "false");
  });

  it("supports creating a note, editing tags, linking outcomes, and trashing/deleting permanently", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();

    render(
      <TooltipProvider>
        <LibraryView
          api={api}
          bots={bootstrap.bots}
          accountName="jackson"
          enterprisePaused={false}
        />
      </TooltipProvider>,
    );

    const nav = screen.getByLabelText("资料库导航");
    const main = screen.getByRole("main");

    await within(main).findByText("Q4-交付验收报告.pdf");

    // 1. New Note dialog creates note and shows it under Notes scope
    fireEvent.click(within(nav).getByRole("button", { name: "新建笔记" }));
    const noteDialog = await screen.findByRole("dialog");
    fireEvent.change(within(noteDialog).getByLabelText("笔记标题"), {
      target: { value: "架构评审备忘" },
    });
    // Switch to Markdown source mode in the new-note dialog to type raw Markdown cleanly in jsdom
    fireEvent.click(within(noteDialog).getByRole("button", { name: "Markdown 源码" }));
    fireEvent.change(within(noteDialog).getByLabelText("笔记内容"), {
      target: { value: "# 重点结论\n保留兼容性" },
    });
    fireEvent.click(within(noteDialog).getByRole("button", { name: "创建笔记" }));
    await within(main).findByText("架构评审备忘");

    fireEvent.click(within(nav).getByRole("button", { name: /^笔记/ }));
    await within(main).findByText("架构评审备忘");
    fireEvent.click(within(nav).getByRole("button", { name: /全部/ }));

    // 2. Edit custom tags on an item
    const docxRow = (await within(main).findByText("2027-供应商框架协议模板.docx")).closest(
      ".library-list-row",
    ) as HTMLElement;
    const moreBtn = within(docxRow).getByRole("button", { name: "更多操作" });
    fireEvent.pointerDown(moreBtn, { button: 0, ctrlKey: false });
    fireEvent.keyDown(moreBtn, { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "编辑标签" }));

    const tagDialog = await screen.findByRole("dialog");
    fireEvent.change(within(tagDialog).getByLabelText("标签"), {
      target: { value: "法务\n2027合同" },
    });
    fireEvent.click(within(tagDialog).getByRole("button", { name: "保存标签" }));
    await waitFor(() => {
      const updatedRow = within(main)
        .getByText("2027-供应商框架协议模板.docx")
        .closest(".library-list-row") as HTMLElement;
      expect(within(updatedRow).getByText("#法务")).toBeInTheDocument();
      expect(within(updatedRow).getByText("#2027合同")).toBeInTheDocument();
    });
    const toolbar = main.querySelector("header") as HTMLElement;
    expect(within(toolbar).getByRole("button", { name: /^#法务/ })).toBeInTheDocument();

    // 3. Link material to an outcome
    const moreBtn2 = within(
      within(main)
        .getByText("2027-供应商框架协议模板.docx")
        .closest(".library-list-row") as HTMLElement,
    ).getByRole("button", { name: "更多操作" });
    fireEvent.pointerDown(moreBtn2, { button: 0, ctrlKey: false });
    fireEvent.keyDown(moreBtn2, { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "关联资料" }));
    const linkDialog = await screen.findByRole("dialog");
    const addLinkBtns = await within(linkDialog).findAllByRole("button", { name: "添加关联" });
    fireEvent.click(addLinkBtns[0]);
    await within(linkDialog).findByRole("button", { name: "移除关联" });
    fireEvent.click(within(linkDialog).getAllByRole("button", { name: "关闭" })[0]);

    // 4. Trash and permanently delete a direct_upload entry
    fireEvent.click(within(nav).getByRole("button", { name: /回收站/ }));
    const trashRow = (await within(main).findByText("W48-旧版草稿备份.pdf")).closest(
      ".library-list-row",
    ) as HTMLElement;
    const trashMore = within(trashRow).getByRole("button", { name: "更多操作" });
    fireEvent.pointerDown(trashMore, { button: 0, ctrlKey: false });
    fireEvent.keyDown(trashMore, { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "永久删除" }));
    const confirmDialog = await screen.findByRole("dialog");
    fireEvent.click(within(confirmDialog).getByRole("button", { name: "永久删除" }));
    await waitFor(() => {
      expect(within(main).queryByText("W48-旧版草稿备份.pdf")).toBeNull();
    });
  });

  it("preserves compact inline mode for the right-side BotInspector", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();

    const { container } = render(
      <TooltipProvider>
        <LibraryView
          api={api}
          bots={bootstrap.bots}
          botId="bot-atlas"
          compact
          enterprisePaused={false}
        />
      </TooltipProvider>,
    );

    await screen.findByText("营收汇总与预算核算.xlsx");
    expect(container.querySelector(".library-workspace")).toBeNull();
    expect(container.querySelector(".bs-lib-list")).not.toBeNull();
  });

  it("collects sibling images in compact bot library into a preview gallery", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    vi.spyOn(api, "listLibrary").mockResolvedValue([
      {
        id: "img-1",
        botId: "bot-atlas",
        name: "shot-1.png",
        kind: "image",
        mimeType: "image/png",
        assetSha256: "1".repeat(64),
        sizeLabel: "10 KB",
        updatedAt: "刚刚",
        sourceLabel: "对话",
        pinned: false,
        trashed: false,
      },
      {
        id: "doc-1",
        botId: "bot-atlas",
        name: "notes.pdf",
        kind: "pdf",
        mimeType: "application/pdf",
        assetSha256: "2".repeat(64),
        sizeLabel: "20 KB",
        updatedAt: "刚刚",
        sourceLabel: "对话",
        pinned: false,
        trashed: false,
      },
      {
        id: "img-2",
        botId: "bot-atlas",
        name: "shot-2.png",
        kind: "image",
        mimeType: "image/png",
        assetSha256: "3".repeat(64),
        sizeLabel: "30 KB",
        updatedAt: "刚刚",
        sourceLabel: "对话",
        pinned: false,
        trashed: false,
      },
    ]);
    const onPreviewDocument = vi.fn();

    render(
      <TooltipProvider>
        <LibraryView
          api={api}
          bots={bootstrap.bots}
          botId="bot-atlas"
          compact
          enterprisePaused={false}
          onPreviewDocument={onPreviewDocument}
        />
      </TooltipProvider>,
    );

    fireEvent.click(await screen.findByRole("button", { name: "shot-2.png" }));
    expect(onPreviewDocument).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "img-2",
        gallery: [
          expect.objectContaining({ id: "img-1", name: "shot-1.png" }),
          expect.objectContaining({ id: "img-2", name: "shot-2.png" }),
        ],
      }),
    );
  });

  it("shows Empty Recycle Bin button in trash scope and clears all trashed items after confirmation", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();

    render(
      <TooltipProvider>
        <LibraryView
          api={api}
          bots={bootstrap.bots}
          accountName="jackson"
          enterprisePaused={false}
        />
      </TooltipProvider>,
    );

    const nav = screen.getByLabelText("资料库导航");
    const main = screen.getByRole("main");

    // Not shown in "全部" scope
    await within(main).findByText("Q4-交付验收报告.pdf");
    expect(within(nav).queryByRole("button", { name: "清空回收站" })).toBeNull();

    // Trash a non-direct-upload deliverable as well so trash has multiple source kinds
    const reportRow = within(main).getByText("Q4-交付验收报告.pdf").closest(".library-list-row") as HTMLElement;
    const reportMore = within(reportRow).getByRole("button", { name: "更多操作" });
    fireEvent.pointerDown(reportMore, { button: 0, ctrlKey: false });
    fireEvent.keyDown(reportMore, { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "移入回收站" }));
    await waitFor(() => {
      expect(within(main).queryByText("Q4-交付验收报告.pdf")).toBeNull();
    });

    // Switch to Trash scope: Empty Recycle Bin button is shown & enabled
    fireEvent.click(within(nav).getByRole("button", { name: /回收站/ }));
    await within(main).findByText("Q4-交付验收报告.pdf");
    await within(main).findByText("W48-旧版草稿备份.pdf");

    // Non-direct-upload trashed file ALSO exposes single-entry "永久删除" action
    const trashedReportRow = within(main)
      .getByText("Q4-交付验收报告.pdf")
      .closest(".library-list-row") as HTMLElement;
    const trashedReportMore = within(trashedReportRow).getByRole("button", { name: "更多操作" });
    fireEvent.pointerDown(trashedReportMore, { button: 0, ctrlKey: false });
    fireEvent.keyDown(trashedReportMore, { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "永久删除" }));
    const singleDeleteDialog = await screen.findByRole("dialog");
    fireEvent.click(within(singleDeleteDialog).getByRole("button", { name: "永久删除" }));
    await waitFor(() => {
      expect(within(main).queryByText("Q4-交付验收报告.pdf")).toBeNull();
    });
    expect(within(main).getByText("W48-旧版草稿备份.pdf")).toBeInTheDocument();

    const emptyBtn = within(nav).getByRole("button", { name: "清空回收站" });
    expect(emptyBtn).toBeEnabled();

    // Open confirmation modal and confirm
    fireEvent.click(emptyBtn);
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/确定要清空回收站中的全部 1 项资料吗/)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "清空回收站" }));

    // Trash becomes empty, notice shown, button disabled
    await within(main).findByText("回收站为空。");
    expect(within(main).getByText("回收站已清空。")).toBeInTheDocument();
    expect(within(nav).getByRole("button", { name: "清空回收站" })).toBeDisabled();

    // Active files remain untouched
    fireEvent.click(within(nav).getByRole("button", { name: /全部/ }));
    await within(main).findByText("营收汇总与预算核算.xlsx");
  });
});
