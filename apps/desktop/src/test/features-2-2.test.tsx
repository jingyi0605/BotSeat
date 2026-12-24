import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MarkdownText, TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import { DecisionInboxView } from "../features/outcomes/DecisionInboxView";
import { QuickCapture } from "../features/outcomes/QuickCapture";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { LibraryView } from "../features/workspace/LibraryView";
import { PluginsView } from "../features/workspace/PluginsView";
import { RoutinesView } from "../features/workspace/RoutinesView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { HttpWorkspaceApi } from "../lib/api-client";

const FEATURE_SOURCES = import.meta.glob<string>("../features/**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

describe("Spec 012 Task 2.2 — Core Product Journeys", () => {
  it("handles chat approval card, secret_input zero-plaintext persistence, quote reply and message send", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();

    render(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-atlas"
          channelTitle="项目管家 Atlas"
          bots={bootstrap.bots}
          enterprisePaused={false}
          isEnterprise
        />
      </TooltipProvider>,
    );

    // Wait for channel messages including external_draft approval card & secret_input card
    await screen.findByText(/即将通过 飞书项目群 发送外部消息/);
    expect(screen.getByText(/安全凭据直交（不留明文）/)).toBeInTheDocument();

    // Verify Markdown bold & GFM table rendered cleanly (no raw "**" markers)
    const boldProgress = screen.getByText("78%", { selector: "strong" });
    expect(boldProgress.tagName).toBe("STRONG");
    expect(screen.queryByText(/\*\*78%\*\*/)).not.toBeInTheDocument();
    expect(screen.getByRole("table")).toBeInTheDocument();
    expect(screen.getByText("数据迁移")).toBeInTheDocument();

    // 1. Edit external_draft preview and approve once
    fireEvent.click(screen.getByRole("button", { name: "修改内容" }));
    const draftBox = screen.getByDisplayValue(/【W51 周报】/);
    fireEvent.change(draftBox, { target: { value: "【W51 修订版】预算已核准，准备发送。" } });
    fireEvent.click(screen.getByRole("button", { name: "保存修改" }));
    await screen.findByText("【W51 修订版】预算已核准，准备发送。");

    fireEvent.click(screen.getByRole("button", { name: "批准并发送" }));
    await screen.findByText("已发送");

    // 2. Submit secret_input: verify real `/secret` payload transmits secretName + value,
    //    and plaintext is wiped immediately without appearing in DOM history
    const secretSpy = vi.spyOn(api, "submitChannelSecret");
    const secretField = screen.getByPlaceholderText(/输入敏感令牌或密码/);
    fireEvent.change(secretField, { target: { value: "super-secret-erp-token-9981" } });
    fireEvent.click(screen.getByRole("button", { name: "安全提交" }));

    await screen.findByText(/ERP_VENDOR_API_TOKEN/);
    expect(secretSpy).toHaveBeenCalledWith("chan-atlas", "msg-101b", {
      name: "ERP_VENDOR_API_TOKEN",
      value: "super-secret-erp-token-9981",
      botId: "bot-atlas",
      protected: true,
    });
    expect(screen.queryByText(/super-secret-erp-token-9981/)).not.toBeInTheDocument();

    // 3. Quote reply and send a new message
    fireEvent.click(screen.getAllByRole("button", { name: /引用/ })[0]);
    const composer = screen.getByPlaceholderText(/向 项目管家 Atlas 发送消息/);
    fireEvent.change(composer, { target: { value: "周三例会前把 UAT 预算追加说明补齐。" } });
    fireEvent.click(screen.getByRole("button", { name: "发送消息" }));

    await screen.findByText("周三例会前把 UAT 预算追加说明补齐。");
  });

  it("refreshes active ChatView automatically when SSE increments refreshSeq (P1-4 regression)", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    const detailSpy = vi.spyOn(api, "getChannelDetail");

    const { rerender } = render(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-atlas"
          channelTitle="项目管家 Atlas"
          bots={bootstrap.bots}
          enterprisePaused={false}
          isEnterprise
          refreshSeq={0}
        />
      </TooltipProvider>,
    );

    await screen.findByText(/即将通过 飞书项目群 发送外部消息/);
    const initialCalls = detailSpy.mock.calls.length;

    rerender(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-atlas"
          channelTitle="项目管家 Atlas"
          bots={bootstrap.bots}
          enterprisePaused={false}
          isEnterprise
          refreshSeq={1043}
        />
      </TooltipProvider>,
    );

    await waitFor(() => expect(detailSpy.mock.calls.length).toBeGreaterThan(initialCalls));
  });

  it("removes @Bot button and triggers inline @ skill & bot mention popover on typing @", async () => {
    const api = new DemoWorkspaceApi("personal");
    const bootstrap = await api.getClientBootstrap();

    render(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-nova"
          channelTitle="Nova"
          bots={bootstrap.bots}
          enterprisePaused={false}
          isEnterprise={false}
        />
      </TooltipProvider>,
    );

    const composer = (await screen.findByPlaceholderText(/向 Nova 发送消息/)) as HTMLInputElement;
    // The legacy @Bot button is removed
    expect(screen.queryByRole("button", { name: "@Bot" })).not.toBeInTheDocument();

    // Typing @ directly opens the inline skill + bot mention popover
    fireEvent.change(composer, { target: { value: "@", selectionStart: 1 } });
    const popover = await screen.findByTestId("composer-mention-popover");
    expect(popover).toBeInTheDocument();

    // Contains both a skill option and a bot option
    const skillOption = await screen.findByTestId("mention-option-weekly-report");
    expect(skillOption).toBeInTheDocument();

    // Selecting the skill inserts `@weekly-report ` and closes the popover
    fireEvent.mouseDown(skillOption);
    expect(composer.value).toBe("@weekly-report ");
    expect(screen.queryByTestId("composer-mention-popover")).not.toBeInTheDocument();

    // Typing another @ filters and inserts a bot via keyboard Enter
    fireEvent.change(composer, {
      target: { value: "@weekly-report @", selectionStart: "@weekly-report @".length },
    });
    await screen.findByTestId("composer-mention-popover");
    fireEvent.keyDown(composer, { key: "ArrowDown" });
    fireEvent.keyDown(composer, { key: "Enter" });
    expect(composer.value).toMatch(/^@weekly-report @\S+ $/);
  });

  it("renders multi-Bot group relay, GroupGoal board, question/handoff/location/user_form cards and stops relay", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();

    const { rerender } = render(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-warroom"
          channelTitle="星河 ERP 联合交付群"
          bots={bootstrap.bots}
          enterprisePaused={false}
          isEnterprise
        />
      </TooltipProvider>,
    );

    await screen.findByText(/多 Bot 接力中 · 当前：财务分析师 Ledger/);
    expect(screen.getByText(/本周五前完成星河 ERP 升级终验交付包/)).toBeInTheDocument();
    expect(await screen.findByText(/人工登录接管（Computer Handoff）/)).toBeInTheDocument();
    expect(screen.getByText(/星河中心 T2 · 18F 作战室/)).toBeInTheDocument();

    // Stop active multi-Bot relay branch
    fireEvent.click(screen.getByRole("button", { name: "立即停止分支" }));
    await screen.findByText("多 Bot 接力已手动停止");

    // Confirm question card
    fireEvent.click(screen.getByRole("button", { name: "确认回答" }));
    await screen.findByText(/你的选择：动用 10% 预备金/);

    // Complete computer handoff
    fireEvent.click(screen.getByRole("button", { name: "我已完成登录，交回 Bot 继续" }));
    await screen.findByText("已交回继续");

    // Verify 6th interactive card: user_form in chan-ledger
    rerender(
      <TooltipProvider>
        <ChatView
          api={api}
          channelId="chan-ledger"
          channelTitle="财务分析师 Ledger"
          bots={bootstrap.bots}
          enterprisePaused={false}
          isEnterprise
        />
      </TooltipProvider>,
    );
    await screen.findByText("终验发票开具信息确认");
    fireEvent.click(screen.getByRole("button", { name: "提交表单" }));
    expect((await screen.findAllByText(/已提交，等待宿主填充/)).length).toBeGreaterThan(0);
  });

  it("supports Outcome intake, contract approval, human-action receipt, evidence pre-approval and Decision Inbox", async () => {
    const api = new DemoWorkspaceApi("enterprise");

    const { rerender } = render(
      <TooltipProvider>
        <OutcomesView api={api} enterprisePaused={false} />
      </TooltipProvider>,
    );

    // Open the chosen goal from the overview.
    fireEvent.click(await screen.findByRole("button", { name: "星河 ERP 升级 · Q4 终验交付包" }));
    // Review opens directly with the decision, evidence and receipt controls.
    expect(await screen.findByRole("button", { name: "验收通过" })).toBeVisible();
    await screen.findByText("Q4-交付验收报告.pdf");

    // 1. Pre-approve L3 evidence and submit human-action receipt
    fireEvent.click(screen.getByRole("button", { name: "预审采纳" }));
    await waitFor(() => {
      expect(screen.getAllByText("已预审采纳")).toHaveLength(2);
    });

    const receiptInput = screen.getByPlaceholderText(/填写现实动作回执/);
    fireEvent.change(receiptInput, { target: { value: "预算追加 8,200 元已获财务总监签批" } });
    fireEvent.click(screen.getByRole("button", { name: "提交回执" }));
    await screen.findByText(/回执记录：预算追加 8,200 元已获财务总监签批/);

    // 2. Switch to contract_review outcome and approve contract
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "关闭" }));
    fireEvent.click(await screen.findByRole("button", { name: "2027 供应商框架协议风险审查" }));
    const approveBtn = await screen.findByRole("button", { name: "是，批准" });
    fireEvent.click(approveBtn);
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: "是，批准" })).not.toBeInTheDocument();
    });

    // 3. Capture from the plus menu and reopen the saved goal.
    const onCreated = vi.fn();
    rerender(
      <QuickCapture
        open
        api={api}
        locale="zh-CN"
        bots={(await api.getClientBootstrap()).bots}
        onCreated={onCreated}
        onClose={() => {}}
        onNavigate={() => {}}
        paused={false}
        pending={0}
        anchor={null}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "新建目标" }));
    const intentInput = screen.getByRole("textbox");
    fireEvent.change(intentInput, { target: { value: "自动整理 Q1 客户续约风险清单" } });
    fireEvent.keyDown(intentInput, { key: "Enter" });
    await waitFor(() => expect(onCreated).toHaveBeenCalledOnce());
    rerender(
      <OutcomesView
        api={api}
        enterprisePaused={false}
        initialId={onCreated.mock.calls[0][0].outcomeId}
      />,
    );
    await screen.findByRole("heading", { name: "自动整理 Q1 客户续约风险清单" });

    // 4. Decision Inbox resolve & withdraw
    render(
      <TooltipProvider>
        <DecisionInboxView api={api} enterprisePaused={false} />
      </TooltipProvider>,
    );

    await screen.findByText(/UAT 验收因外部团队加班超支/);
    const confirmBtns = screen.getAllByRole("button", { name: "提交裁决" });
    fireEvent.click(confirmBtns[0]);

    // Switch filter to All and verify resolved result renders
    fireEvent.click(screen.getByRole("radio", { name: /全部/ }));
    await screen.findByText(/裁决结果：从项目预备金池划拨补足/);
  });

  it("supports Routines/CalDAV, Library pin/trash/restore, and Plugin Center + LazyToolCatalog + OpenAPI import", async () => {
    const api = new DemoWorkspaceApi("enterprise");

    // 1. Routines + CalDAV
    const { unmount: unmountRoutines } = render(
      <TooltipProvider>
        <RoutinesView api={api} enterprisePaused={false} />
      </TooltipProvider>,
    );
    await screen.findByText("每周五项目进度与预算周报");
    expect(screen.getByText(/iCalendar \/ CalDAV 日历订阅/)).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: "立即试跑" })[0]);
    await screen.findByText(/手动试跑完成/);
    unmountRoutines();

    // 2. Library pin + trash + restore
    const { unmount: unmountLib } = render(
      <TooltipProvider>
        <LibraryView api={api} enterprisePaused={false} />
      </TooltipProvider>,
    );
    const libMain = screen.getByRole("main");
    await within(libMain).findByText("Q4-交付验收报告.pdf");
    const libNav = screen.getByLabelText("资料库导航");
    fireEvent.click(within(libNav).getByRole("button", { name: /回收站/ }));
    const trashedTitle = await within(libMain).findByText("W48-旧版草稿备份.pdf");
    const trashedRow = trashedTitle.closest(".library-list-row") as HTMLElement;
    const moreBtn = within(trashedRow).getByRole("button", { name: "更多操作" });
    fireEvent.pointerDown(moreBtn, { button: 0, ctrlKey: false });
    fireEvent.keyDown(moreBtn, { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "恢复" }));
    fireEvent.click(within(libNav).getByRole("button", { name: /全部/ }));
    await within(libMain).findByText("W48-旧版草稿备份.pdf");
    unmountLib();

    // 3. Plugin Center: featured shelf, fixed categories, installed management, skills and custom MCP
    render(
      <TooltipProvider>
        <PluginsView api={api} isEnterprise enterprisePaused={false} />
      </TooltipProvider>,
    );
    await screen.findByRole("button", { name: "飞书协作与消息" });
    expect(screen.getByRole("button", { name: "GitHub Issues & PR" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /即时通讯/ })).toBeInTheDocument();
    // Built-in plugins show their real bundled brand icon; custom packages fall back to the category mark
    const githubCard = screen.getByRole("button", { name: "GitHub Issues & PR" });
    expect(githubCard.querySelector('[data-plugin-icon="github"] img')).not.toBeNull();

    // Featured: an uninstalled plugin can be installed in place
    const wechatCard = screen.getByRole("button", { name: "微信 iLink 桥接" });
    fireEvent.click(within(wechatCard).getByRole("button", { name: "安装" }));
    await waitFor(() => expect(within(wechatCard).queryByRole("button", { name: "安装" })).toBeNull());

    // Installed view lists every installed plugin, enterprise-managed ones stay read-only
    fireEvent.click(screen.getByRole("button", { name: /已安装/ }));
    await screen.findByText("星河 ERP 内部 API (OpenAPI 3.1)");
    expect(screen.getByText("Hub 托管只读")).toBeInTheDocument();

    // Detail panel opens from a row
    fireEvent.click(screen.getByText("GitHub Issues & PR"));
    const panel = await screen.findByTestId("plugin-detail-panel");
    expect(within(panel).getByText("开发工具")).toBeInTheDocument();
    fireEvent.click(within(panel).getByRole("button", { name: "返回" }));

    // Skills: create a shared skill and see plugin-provided ones as read-only
    fireEvent.click(screen.getByRole("button", { name: /^技能/ }));
    await screen.findByText("Weekly Report");
    expect(screen.getByText("由插件提供，只读")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "新建技能" }));
    fireEvent.change(await screen.findByLabelText("名称"), { target: { value: "周报撰写" } });
    fireEvent.change(screen.getByLabelText("技能内容（Markdown）"), {
      target: { value: "# 周报\n汇总进展" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await screen.findByText("周报撰写");

    // Search spans plugins and skills
    fireEvent.change(screen.getByLabelText("搜索插件或技能"), { target: { value: "周报" } });
    await screen.findByText("匹配的技能");
  });

  it("renders Markdown headings, inline styles, code blocks, tables, lists and blocks unsafe javascript links", () => {
    const sample = [
      "## 架构摘要",
      "",
      "支持 **粗体**、*斜体*、~~删除线~~、`pnpm build`、[安全链接](https://botseat.dev) 与 [恶意链接](javascript:alert(1))。",
      "",
      "- [x] 已完成任务",
      "- [ ] 待办任务",
      "",
      "```ts",
      "const ok = true;",
      "```",
    ].join("\n");

    render(<MarkdownText content={sample} />);

    expect(screen.getByRole("heading", { level: 2, name: "架构摘要" })).toBeInTheDocument();
    expect(screen.getByText("粗体").tagName).toBe("STRONG");
    expect(screen.getByText("斜体").tagName).toBe("EM");
    expect(screen.getByText("删除线").tagName).toBe("DEL");
    expect(screen.getByText("pnpm build").tagName).toBe("CODE");

    const safeLink = screen.getByRole("link", { name: "安全链接" });
    expect(safeLink).toHaveAttribute("href", "https://botseat.dev");
    expect(screen.queryByRole("link", { name: "恶意链接" })).not.toBeInTheDocument();
    expect(screen.getByText(/恶意链接/)).toBeInTheDocument();

    expect(screen.getByText("已完成任务")).toBeInTheDocument();
    expect(screen.getByText("const ok = true;")).toBeInTheDocument();
  });

  it("hides user sender label, enables copy/share/reply context menu for user & bot messages, and highlights bot message only while menu is open", async () => {
    const api = new DemoWorkspaceApi("enterprise");
    const bootstrap = await api.getClientBootstrap();
    const detail = await api.getChannelDetail("chan-atlas");
    const userMsg = detail.messages.find((m) => m.senderKind === "user");
    const botMsg = detail.messages.find((m) => m.senderKind === "bot");
    expect(userMsg).toBeDefined();
    expect(botMsg).toBeDefined();

    const writeText = vi.fn().mockResolvedValue(undefined);
    const originalClipboard = navigator.clipboard;
    const originalShare = navigator.share;
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    Object.defineProperty(navigator, "share", {
      configurable: true,
      value: undefined,
    });

    try {
      render(
        <TooltipProvider>
          <ChatView
            api={api}
            channelId="chan-atlas"
            channelTitle="项目管家 Atlas"
            bots={bootstrap.bots}
            enterprisePaused={false}
            isEnterprise
          />
        </TooltipProvider>,
      );

      const userBubble = await screen.findByTestId(`chat-message-${userMsg!.id}`);
      const botArticle = await screen.findByTestId(`chat-message-${botMsg!.id}`);

      // 1. User message sender label (e.g. "user" / "周明远") is removed below user bubble
      expect(screen.queryByText(userMsg!.senderName)).not.toBeInTheDocument();

      // 3. Bot message starts without context-menu highlight
      expect(botArticle).toHaveClass("bs-chat-bot-message");
      expect(botArticle).not.toHaveAttribute("data-context-menu-open");

      // 2a. Right-click user message -> opens Copy / Share / Reply menu
      fireEvent.contextMenu(userBubble, { clientX: 160, clientY: 120 });
      expect(screen.getByRole("menu", { name: "消息操作" })).toBeInTheDocument();
      expect(screen.getByRole("menuitem", { name: "复制" })).toBeInTheDocument();
      expect(screen.getByRole("menuitem", { name: "分享" })).toBeInTheDocument();
      expect(screen.getByRole("menuitem", { name: "回复" })).toBeInTheDocument();
      expect(userBubble).toHaveAttribute("data-context-menu-open", "true");
      expect(botArticle).not.toHaveAttribute("data-context-menu-open");

      // Copy user message
      fireEvent.click(screen.getByRole("menuitem", { name: "复制" }));
      await waitFor(() => expect(writeText).toHaveBeenCalledWith(userMsg!.content.trim()));
      await screen.findByText("已复制消息");
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(userBubble).not.toHaveAttribute("data-context-menu-open");

      // Reply to user message via context menu
      fireEvent.contextMenu(userBubble, { clientX: 160, clientY: 120 });
      fireEvent.click(screen.getByRole("menuitem", { name: "回复" }));
      expect(
        screen.getByText(new RegExp(`引用 ${userMsg!.senderName}:`)),
      ).toBeInTheDocument();

      // 2b + 3. Right-click bot message -> highlights bot message ONLY while menu is open
      fireEvent.contextMenu(botArticle, { clientX: 200, clientY: 220 });
      expect(screen.getByRole("menu", { name: "消息操作" })).toBeInTheDocument();
      expect(botArticle).toHaveAttribute("data-context-menu-open", "true");

      // Escape dismisses menu and immediately clears bot highlight
      fireEvent.keyDown(window, { key: "Escape" });
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
      expect(botArticle).not.toHaveAttribute("data-context-menu-open");

      // Share bot message falls back to clipboard when navigator.share is unavailable
      fireEvent.contextMenu(botArticle, { clientX: 200, clientY: 220 });
      fireEvent.click(screen.getByRole("menuitem", { name: "分享" }));
      await waitFor(() =>
        expect(writeText).toHaveBeenLastCalledWith(expect.stringContaining(botMsg!.content.trim())),
      );
      await screen.findByText("已复制分享内容");
      expect(botArticle).not.toHaveAttribute("data-context-menu-open");

      // Share invokes native navigator.share when available
      const shareMock = vi.fn().mockResolvedValue(undefined);
      Object.defineProperty(navigator, "share", {
        configurable: true,
        value: shareMock,
      });
      fireEvent.contextMenu(botArticle, { clientX: 200, clientY: 220 });
      fireEvent.click(screen.getByRole("menuitem", { name: "分享" }));
      await waitFor(() =>
        expect(shareMock).toHaveBeenCalledWith({
          title: "项目管家 Atlas",
          text: expect.stringContaining(botMsg!.content.trim()),
        }),
      );

      // Right-clicking inside an input inside a chat card must not open the message context menu
      const secretField = screen.getByPlaceholderText(/输入敏感令牌或密码/);
      fireEvent.contextMenu(secretField, { clientX: 120, clientY: 240 });
      expect(screen.queryByRole("menu")).not.toBeInTheDocument();
    } finally {
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: originalClipboard,
      });
      Object.defineProperty(navigator, "share", {
        configurable: true,
        value: originalShare,
      });
    }
  });

  it("renders snake_case sender_bot_id history but uses current membership for group mentions", async () => {
    const fetchMock = vi.fn().mockImplementation((input: string | URL) => {
      const url = String(input);
      if (url.includes("/reply-preview")) {
        return Promise.resolve(Response.json({ revision: 0, active: false }));
      }
      if (url.endsWith("/channels/chan-snow")) {
        return Promise.resolve(Response.json({ members: [] }));
      }
      if (url.includes("/history")) {
        return Promise.resolve(
          new Response(
            JSON.stringify({
              channelId: "chan-snow",
              messages: [
                {
                  id: "msg-snow-1",
                  channel_id: "chan-snow",
                  sender_kind: "bot",
                  sender_bot_id: "bot-snow",
                  content: "当前状态：你名下现在只有我一个机器人。",
                  created_at: "2026-12-22T16:50:00Z",
                },
                {
                  id: "msg-snow-2",
                  channel_id: "chan-snow",
                  sender_kind: "bot",
                  sender_bot_id: null,
                  content: "兜底匹配当前单聊 Bot 头像。",
                  created_at: "2026-12-22T16:51:00Z",
                },
              ],
            }),
            { status: 200, headers: { "Content-Type": "application/json" } },
          ),
        );
      }
      return Promise.resolve(
        new Response(JSON.stringify([]), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      );
    });
    const liveApi = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => null,
      fetchImpl: fetchMock as unknown as typeof fetch,
    });

    const detail = await liveApi.getChannelDetail("chan-snow");
    expect(detail.messages[0]?.senderBotId).toBe("bot-snow");

    const { container } = render(
      <TooltipProvider>
        <ChatView
          api={liveApi}
          channelId="chan-snow"
          channelTitle="雪兔"
          channelKind="group"
          defaultBotId="bot-snow"
          bots={[
            {
              id: "bot-snow",
              name: "雪兔",
              title: "通用助理",
              description: "默认伙伴",
              status: "active",
              spaceType: "personal",
              enterpriseLifecycle: "active",
              ownershipEpoch: 1,
              icon: "robot-v1-bunny-1201",
              color: "pearl",
              notifyLevel: "all",
              updatedAt: "2026-12-22T16:50:00Z",
            },
          ]}
          enterprisePaused={false}
          isEnterprise={false}
        />
      </TooltipProvider>,
    );

    await screen.findByText(/当前状态：你名下现在只有我一个机器人/);
    const avatars = container.querySelectorAll('svg[data-robot-icon="robot-v1-bunny-1201"]');
    expect(avatars).toHaveLength(2);
    expect(screen.getAllByText("雪兔")).toHaveLength(2);
    expect(screen.queryByText("bot")).not.toBeInTheDocument();

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "@雪兔" } });
    expect(await screen.findByText("未找到匹配的技能或机器人")).toBeVisible();
    expect(screen.queryByRole("option")).toBeNull();
  });

  it("enforces zero cross-feature circular imports across features/{chat,outcomes,workspace}", () => {
    const entries = Object.entries(FEATURE_SOURCES);
    expect(entries.length).toBeGreaterThanOrEqual(7);
    const domains = ["chat", "outcomes", "workspace"] as const;

    for (const [filePath, source] of entries) {
      const domainMatch = filePath.match(/^\.\.\/features\/(chat|outcomes|workspace)\//);
      if (!domainMatch) continue;
      const currentDomain = domainMatch[1];
      for (const other of domains) {
        if (other === currentDomain) continue;
        const forbiddenPattern = new RegExp(`from\\s+["']\\.\\.\\/${other}(\\/|["'])`);
        expect(
          forbiddenPattern.test(source),
          `${filePath} must not import directly from ../${other}`,
        ).toBe(false);
      }
    }
  });
});
