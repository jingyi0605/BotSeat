import { useCallback, useState } from "react";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { LibraryView } from "../features/workspace/LibraryView";
import { NotesWorkspace } from "../features/workspace/library/NotesWorkspace";
import {
  applyMarkdownFormat,
  detectNoteMentionQuery,
  extractUncheckedMarkdownTodos,
} from "../features/workspace/library/markdown-note-utils";
import { noteLinkStatus } from "../features/workspace/library/note-status";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { translate } from "../i18n";

function installMemoryLocalStorage() {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      get length() {
        return store.size;
      },
      clear: () => store.clear(),
      getItem: (k: string) => store.get(k) ?? null,
      key: (i: number) => [...store.keys()][i] ?? null,
      removeItem: (k: string) => store.delete(k),
      setItem: (k: string, v: string) => store.set(k, String(v)),
    } satisfies Storage,
  });
}

describe("Spec 019.1: Library Markdown Notes & Goals Entry Consolidation", () => {
  beforeEach(() => {
    installMemoryLocalStorage();
  });

  it("applies Markdown formatting, extracts unchecked checkboxes, and detects @mentions", () => {
    const bold = applyMarkdownFormat("hello world", 6, 11, "bold");
    expect(bold.value).toBe("hello **world**");

    const checklist = applyMarkdownFormat("Buy milk", 0, 8, "checklist");
    expect(checklist.value).toBe("- [ ] Buy milk");

    const extracted = extractUncheckedMarkdownTodos(
      [
        "# Release",
        "- [x] Done item",
        "- [ ] Ship API",
        "* [ ] Update docs",
        "```",
        "- [ ] Ignore code fence",
        "```",
      ].join("\n"),
    );
    expect(extracted).toEqual(["Ship API", "Update docs"]);

    const mention = detectNoteMentionQuery("Ask @Atl", 8);
    expect(mention).toEqual({ query: "Atl", start: 4, end: 8 });
  });

  it("maps raw outcome wire statuses to localized labels and semantic pill tones", () => {
    const label = (status: string) => translate("zh-CN", noteLinkStatus(status).labelKey);
    expect(noteLinkStatus("open")).toEqual({ labelKey: "goOpen", tone: "open" });
    expect(label("open")).toBe("未完成");
    expect(noteLinkStatus("completed").tone).toBe("done");
    expect(noteLinkStatus("done").tone).toBe("done");
    expect(label("done")).toBe("已完成");
    expect(noteLinkStatus("running").tone).toBe("active");
    expect(noteLinkStatus("executing").tone).toBe("active");
    expect(noteLinkStatus("paused").tone).toBe("attention");
    expect(noteLinkStatus("failed").tone).toBe("danger");
    expect(noteLinkStatus("cancelled").tone).toBe("muted");
    expect(translate("en-US", noteLinkStatus("open").labelKey)).toBe("Open");
    // Unknown wire values still render a localized fallback instead of raw text
    expect(label("some_future_state")).toBe("等待中");
  });

  it("removes the Notes sub-tab from the Goals page while keeping Notes in Library", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();

    render(
      <TooltipProvider>
        <OutcomesView
          api={api}
          locale="zh-CN"
          enterprisePaused={false}
          bots={bootstrap.bots}
          library={
            <LibraryView
              api={api}
              bots={bootstrap.bots}
              locale="zh-CN"
              accountName="jackson"
              enterprisePaused={false}
            />
          }
        />
      </TooltipProvider>,
    );

    const subnav = screen.getByRole("navigation", { name: "目标" });
    expect(within(subnav).getByRole("button", { name: "总览" })).toBeInTheDocument();
    expect(within(subnav).getByRole("button", { name: "全部记录" })).toBeInTheDocument();
    expect(within(subnav).getByRole("button", { name: /待我处理/ })).toBeInTheDocument();
    expect(within(subnav).queryByRole("button", { name: "笔记" })).toBeNull();

    // Switch to Library tab -> duplicate "笔记" scope is removed (Notes has its own top-level tab)
    fireEvent.click(screen.getByRole("button", { name: "资料库" }));
    const libCategories = await screen.findByRole("navigation", { name: "资料分类" });
    expect(within(libCategories).queryByRole("button", { name: /^笔记/ })).toBeNull();
  });

  it("renders Notes as a top-level tab with collapsible left list and inline right editor", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    await api.createLibraryNote("第一条笔记", "## 概要\n- [ ] 待办 A");
    await api.createLibraryNote("第二条笔记", "正文内容 B");

    render(
      <TooltipProvider>
        <OutcomesView
          api={api}
          locale="zh-CN"
          enterprisePaused={false}
          bots={bootstrap.bots}
          notes={
            <NotesWorkspace
              api={api}
              bots={bootstrap.bots}
              locale="zh-CN"
              enterprisePaused={false}
            />
          }
          library={
            <LibraryView
              api={api}
              bots={bootstrap.bots}
              locale="zh-CN"
              accountName="jackson"
              enterprisePaused={false}
            />
          }
        />
      </TooltipProvider>,
    );

    // Top-level navigation includes Goals, Calendar, Notes, and Library
    const topNav = screen.getByRole("navigation", { name: "目标管理" });
    expect(within(topNav).getByRole("button", { name: "目标" })).toBeInTheDocument();
    expect(within(topNav).getByRole("button", { name: "日历" })).toBeInTheDocument();
    const notesTabBtn = within(topNav).getByRole("button", { name: "笔记" });
    expect(notesTabBtn).toBeInTheDocument();
    expect(within(topNav).getByRole("button", { name: "资料库" })).toBeInTheDocument();

    // Switch to top-level Notes tab -> left list + inline right editor render without a modal dialog
    fireEvent.click(notesTabBtn);
    const listPane = await screen.findByRole("complementary", { name: "笔记列表" });
    expect(within(listPane).getByText("第一条笔记")).toBeInTheDocument();
    expect(within(listPane).getByText("第二条笔记")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();

    // Clicking a note in the left list loads it inline in the right editor
    fireEvent.click(within(listPane).getByText("第一条笔记"));
    await waitFor(() => {
      expect(screen.getByLabelText("笔记标题")).toHaveValue("第一条笔记");
    });

    // The expand control stays out of the accessibility tree while the list is open
    expect(screen.queryByRole("button", { name: "展开笔记列表" })).toBeNull();

    // Left note list can be collapsed and expanded back; it stays mounted for the slide
    // animation but is hidden from assistive tech and keyboard focus while collapsed.
    fireEvent.click(screen.getByRole("button", { name: "收起笔记列表" }));
    expect(screen.queryByRole("complementary", { name: "笔记列表" })).toBeNull();
    expect(listPane).toHaveAttribute("aria-hidden", "true");
    expect(listPane).toHaveAttribute("inert");
    expect(listPane).toHaveAttribute("data-state", "closed");
    expect(listPane.closest(".notes-workspace")).toHaveAttribute("data-list-collapsed", "true");
    fireEvent.click(screen.getByRole("button", { name: "展开笔记列表" }));
    expect(await screen.findByRole("complementary", { name: "笔记列表" })).toBeInTheDocument();
    expect(listPane).not.toHaveAttribute("aria-hidden");
    expect(listPane).not.toHaveAttribute("inert");
    expect(listPane).toHaveAttribute("data-state", "open");
    expect(screen.queryByRole("button", { name: "展开笔记列表" })).toBeNull();
  });

  it("supports Markdown editing, @bot mention to DM, one-click to-do generation, and Goal linking in Library", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    const onOpenChannel = vi.fn();
    const onOpenOutcome = vi.fn();

    await api.createLibraryNote(
      "Q4 上线备忘",
      "## 待办事项\n- [ ] 完成压力测试\n- [ ] 发布公告\n",
    );

    render(
      <TooltipProvider>
        <LibraryView
          api={api}
          bots={bootstrap.bots}
          locale="zh-CN"
          accountName="jackson"
          enterprisePaused={false}
          onOpenChannel={onOpenChannel}
          onOpenOutcome={onOpenOutcome}
        />
      </TooltipProvider>,
    );

    const main = screen.getByRole("main");
    const noteRow = await within(main).findByText("Q4 上线备忘");
    fireEvent.click(noteRow);

    // 1. Tiptap WYSIWYG editor opens with rendered Markdown heading & interactive task list checkboxes
    const dialog = await screen.findByRole("dialog");
    const wysiwyg = await within(dialog).findByRole("textbox", { name: "笔记内容" });
    await waitFor(() => {
      expect(wysiwyg.textContent).toContain("完成压力测试");
      expect(wysiwyg.querySelector("h2")?.textContent).toBe("待办事项");
      expect(wysiwyg.querySelectorAll('input[type="checkbox"]').length).toBe(2);
    });
    // Opening an untouched note must not mark it dirty or enable Undo
    expect(within(dialog).getByRole("button", { name: "保存" })).toBeDisabled();
    expect(within(dialog).getByRole("button", { name: "撤销" })).toBeDisabled();

    // Maximize inside app window and restore toggle
    expect(dialog).not.toHaveAttribute("data-maximized");
    fireEvent.click(within(dialog).getByRole("button", { name: "窗口内铺满" }));
    expect(dialog).toHaveAttribute("data-maximized", "true");
    fireEvent.click(within(dialog).getByRole("button", { name: "取消铺满" }));
    expect(dialog).not.toHaveAttribute("data-maximized");

    // Global memory sync is a compact icon toggle (aria-pressed) instead of a text switch
    const memoryToggle = within(dialog).getByRole("button", { name: "同步到全局记忆" });
    const memoryInitiallyOn = memoryToggle.getAttribute("aria-pressed") === "true";
    fireEvent.click(memoryToggle);
    expect(memoryToggle).toHaveAttribute("aria-pressed", memoryInitiallyOn ? "false" : "true");
    expect(within(dialog).getByRole("button", { name: "保存" })).toBeEnabled();
    fireEvent.click(memoryToggle);
    expect(memoryToggle).toHaveAttribute("aria-pressed", memoryInitiallyOn ? "true" : "false");
    expect(within(dialog).getByRole("button", { name: "保存" })).toBeDisabled();

    // Inspector can be collapsed for distraction-free writing and restored in one click
    fireEvent.click(within(dialog).getByRole("button", { name: "隐藏协作面板（专注写作）" }));
    expect(within(dialog).queryByLabelText("@机器人问答与处理")).toBeNull();
    expect(within(dialog).queryByRole("complementary", { name: "笔记协作面板" })).toBeNull();
    expect(dialog.querySelector(".library-note-body")).toHaveAttribute("data-inspector", "closed");
    fireEvent.click(within(dialog).getByRole("button", { name: "显示协作面板" }));
    expect(within(dialog).getByLabelText("@机器人问答与处理")).toBeInTheDocument();
    const inspector = dialog.querySelector(".library-note-sidebar");
    expect(inspector).toHaveAttribute("data-state", "open");
    expect(inspector).not.toHaveAttribute("aria-hidden");
    expect(inspector).not.toHaveAttribute("inert");

    // Toggling a checkbox directly in WYSIWYG updates the unchecked to-do count
    const firstCheckbox = wysiwyg.querySelector('input[type="checkbox"]') as HTMLInputElement;
    fireEvent.click(firstCheckbox);
    await within(dialog).findByRole("button", { name: /从 1 个复选框生成待办/ });
    // Uncheck it back so 2 items remain unchecked before appending the 3rd
    fireEvent.click(wysiwyg.querySelector('input[type="checkbox"]') as HTMLInputElement);
    await within(dialog).findByRole("button", { name: /从 2 个复选框生成待办/ });

    // Switch to Markdown source mode, append a 3rd checklist item, switch back to WYSIWYG, add a tag & save
    fireEvent.click(within(dialog).getByRole("button", { name: "Markdown 源码" }));
    const textarea = within(dialog).getByLabelText("笔记内容") as HTMLTextAreaElement;
    fireEvent.change(textarea, {
      target: { value: "## 待办事项\n- [ ] 完成压力测试\n- [ ] 发布公告\n- [ ] 核对指标" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "所见即所得" }));
    await waitFor(() => {
      const updatedWysiwyg = within(dialog).getByRole("textbox", { name: "笔记内容" });
      expect(updatedWysiwyg.querySelectorAll('input[type="checkbox"]').length).toBe(3);
    });
    // Tags live behind a compact "添加标签" trigger instead of a permanent bordered row
    expect(within(dialog).queryByPlaceholderText("添加标签后按回车…")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "添加标签" }));
    const tagInput = within(dialog).getByPlaceholderText("添加标签后按回车…");
    fireEvent.change(tagInput, { target: { value: "发布清单" } });
    fireEvent.keyDown(tagInput, { key: "Enter" });
    expect(within(dialog).getByText("#发布清单")).toBeInTheDocument();
    const saveBtn = within(dialog).getByRole("button", { name: "保存" });
    expect(saveBtn).toBeEnabled();
    fireEvent.click(saveBtn);
    await within(dialog).findByText("已保存");

    // 2. One-click checklist to-do generation keeps note intact
    const checklistBtn = within(dialog).getByRole("button", { name: /从 3 个复选框生成待办/ });
    fireEvent.click(checklistBtn);
    await within(dialog).findByText(/已保留原笔记并生成 3 条关联待办/);
    const generatedTodo = within(dialog).getByRole("button", { name: /完成压力测试/ });
    expect(generatedTodo).toBeInTheDocument();
    // Generated to-dos show a localized status pill instead of the raw wire status
    const todoPill = generatedTodo.querySelector(".library-note-status-pill");
    expect(todoPill).toHaveTextContent("未完成");
    expect(todoPill).toHaveAttribute("data-tone", "open");
    expect(within(dialog).queryByText("open")).toBeNull();

    // 3. AI extraction preview + confirm
    const aiBtn = within(dialog).getByRole("button", { name: "AI 智能提取待办" });
    fireEvent.click(aiBtn);
    const confirmAiBtn = await within(dialog).findByRole("button", { name: /确认生成选中待办/ });
    fireEvent.click(confirmAiBtn);
    await waitFor(() => {
      expect(within(dialog).queryByRole("button", { name: /确认生成选中待办/ })).toBeNull();
    });

    // 4. Link a Goal from inside the note editor
    fireEvent.click(within(dialog).getByRole("button", { name: "关联目标" }));
    const linkBtn = (await screen.findAllByRole("button", { name: "添加关联" }))[0];
    expect(linkBtn).toBeDefined();
    fireEvent.click(linkBtn!);
    await screen.findByRole("button", { name: "移除关联" });
    const closeBtns = screen.getAllByRole("button", { name: "关闭" });
    fireEvent.click(closeBtns[closeBtns.length - 1]!);

    // Linked goals also render localized status pills (never raw snake_case wire values)
    const goalPills = await waitFor(() => {
      const pills = Array.from(
        dialog.querySelectorAll(".library-note-linked-row .library-note-status-pill"),
      );
      expect(pills.length).toBeGreaterThan(0);
      return pills;
    });
    for (const pill of goalPills) {
      expect(pill.textContent).not.toMatch(/^[a-z_]+$/);
      expect(pill.getAttribute("data-tone")).toMatch(/^(open|active|attention|done|danger|muted)$/);
    }

    // 5. @ mention a bot -> sends note context and jumps to bot DM channel
    const mentionInput = within(dialog).getByLabelText("@机器人问答与处理");
    fireEvent.change(mentionInput, {
      target: { value: "@Atlas", selectionStart: 6 },
    });
    const listbox = await within(dialog).findByRole("listbox");
    fireEvent.mouseDown(within(listbox).getByRole("button", { name: /Atlas/ }));
    fireEvent.change(mentionInput, {
      target: { value: "@项目管家 Atlas 请帮我评估风险" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "发给机器人" }));

    await waitFor(() => {
      expect(onOpenChannel).toHaveBeenCalledTimes(1);
    });
    const [channelId, messageId] = onOpenChannel.mock.calls[0]!;
    expect(typeof channelId).toBe("string");
    expect(channelId.length).toBeGreaterThan(0);
    expect(typeof messageId).toBe("string");
  });

  it("displays linked Library notes inside GoalDetail and invokes onOpenLibraryNote on click", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    const outcomes = await api.listOutcomes();
    const targetGoal = outcomes[0]!;
    const createdNote = await api.createLibraryNote("目标复盘笔记", "# 复盘要点\n- 关键结论");
    await api.addLibraryEntryLink(createdNote.id, targetGoal.id);
    const onOpenLibraryNote = vi.fn();

    render(
      <TooltipProvider>
        <OutcomesView
          api={api}
          locale="zh-CN"
          enterprisePaused={false}
          bots={bootstrap.bots}
          initialId={targetGoal.id}
          onOpenLibraryNote={onOpenLibraryNote}
        />
      </TooltipProvider>,
    );

    const linkedNoteBtn = await screen.findByRole("button", { name: /关联笔记 · 目标复盘笔记/ });
    fireEvent.click(linkedNoteBtn);
    expect(onOpenLibraryNote).toHaveBeenCalledWith(createdNote.id);
  });

  it("keeps LibraryNoteEditor open after onInitialNoteConsumed and supports re-opening the same note from GoalDetail", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    const outcomes = await api.listOutcomes();
    const targetGoal = outcomes[0]!;
    const createdNote = await api.createLibraryNote("重复打开笔记", "# 复盘内容\n- [ ] 验证重复打开");
    await api.addLibraryEntryLink(createdNote.id, targetGoal.id);

    function Harness() {
      const [goalTarget, setGoalTarget] = useState<{
        id?: string | null;
        libraryNoteId?: string | null;
        seq?: number;
      }>({ id: targetGoal.id });
      const handleConsumed = useCallback(() => {
        setGoalTarget((prev) =>
          prev.libraryNoteId ? { ...prev, libraryNoteId: null } : prev,
        );
      }, []);

      return (
        <TooltipProvider>
          <OutcomesView
            key={[goalTarget.id, goalTarget.seq].join(":")}
            api={api}
            locale="zh-CN"
            enterprisePaused={false}
            bots={bootstrap.bots}
            initialId={goalTarget.id}
            initialTab={goalTarget.libraryNoteId ? "library" : "goalOverview"}
            onOpenLibraryNote={(entryId) =>
              setGoalTarget((prev) => ({
                libraryNoteId: entryId,
                seq: (prev.seq ?? 0) + 1,
              }))
            }
            library={
              <LibraryView
                api={api}
                bots={bootstrap.bots}
                locale="zh-CN"
                accountName="jackson"
                enterprisePaused={false}
                initialNoteId={goalTarget.libraryNoteId}
                onInitialNoteConsumed={handleConsumed}
                onOpenOutcome={(id) =>
                  setGoalTarget((prev) => ({ id, seq: (prev.seq ?? 0) + 1 }))
                }
              />
            }
          />
        </TooltipProvider>
      );
    }

    render(<Harness />);

    // First click from GoalDetail -> opens Library and keeps note editor mounted after consumption
    fireEvent.click(await screen.findByRole("button", { name: /关联笔记 · 重复打开笔记/ }));
    const firstDialog = await screen.findByRole("dialog");
    expect(within(firstDialog).getByLabelText("笔记标题")).toHaveValue("重复打开笔记");

    // Jump back to Goal from inside the note editor, then click the same linked note a second time
    const goalOpenBtn = within(firstDialog)
      .getAllByRole("button", { name: new RegExp(targetGoal.title) })
      .find((btn) => !btn.getAttribute("aria-label")?.startsWith("取消关联"));
    expect(goalOpenBtn).toBeDefined();
    fireEvent.click(goalOpenBtn!);
    fireEvent.click(await screen.findByRole("button", { name: /关联笔记 · 重复打开笔记/ }));
    const secondDialog = await screen.findByRole("dialog");
    expect(within(secondDialog).getByLabelText("笔记标题")).toHaveValue("重复打开笔记");
  });
});
