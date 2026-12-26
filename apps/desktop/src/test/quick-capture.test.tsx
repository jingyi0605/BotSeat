// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { readFileSync } from "node:fs";
// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { resolve } from "node:path";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Tooltip, TooltipProvider } from "../components/ui/Tooltip";
import { QuickCapture, captureDraft } from "../features/outcomes/QuickCapture";
import { OutcomesView } from "../features/outcomes/OutcomesView";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";

declare const __dirname: string;

async function fixture(anchor: HTMLElement | null = null) {
  const api = new DemoWorkspaceApi("personal");
  const bots = (await api.getClientBootstrap()).bots;
  const props = {
    open: true,
    onClose: vi.fn(),
    onCreated: vi.fn(),
    onNavigate: vi.fn(),
    api,
    bots,
    paused: false,
    anchor,
    locale: "en-US" as const,
  };
  render(<QuickCapture {...props} />);
  return { ...props, input: screen.getByRole("textbox") };
}

describe("Quick capture", () => {
  it("focuses on open, preserves IME and line breaks and submits the original draft once", async () => {
    const { input, api, onCreated, onClose } = await fixture();
    const submit = vi.spyOn(api, "createOutcomeIntake");
    expect(input).toHaveFocus();
    expect(screen.getByRole("button", { name: "New Bot" })).toBeVisible();
    fireEvent.change(input, { target: { value: "Prepare report\nCall supplier" } });
    expect(screen.queryByRole("button", { name: "New Bot" })).toBeNull();
    fireEvent.keyDown(input, { key: "Enter", isComposing: true });
    fireEvent.keyDown(input, { key: "Enter", shiftKey: true });
    expect(submit).not.toHaveBeenCalled();
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(onCreated).toHaveBeenCalledOnce());
    expect(onClose).toHaveBeenCalledOnce();
    expect(onCreated).toHaveBeenCalledWith({ outcomeId: (await submit.mock.results[0].value).id });
    expect(submit).toHaveBeenCalledWith(
      "Prepare report\nCall supplier",
      expect.any(String),
      [],
      expect.objectContaining({ kind: "auto", botId: "bot-atlas" }),
    );
  });
  it("keeps a failed draft and reuses its request id", async () => {
    const { input, api, onCreated } = await fixture();
    const submit = vi.spyOn(api, "createOutcomeIntake").mockRejectedValueOnce(new Error("offline"));
    fireEvent.change(input, { target: { value: "Review budget" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(await screen.findByRole("alert")).toHaveTextContent("offline");
    expect(input).toHaveValue("Review budget");
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(onCreated).toHaveBeenCalledOnce());
    expect(submit.mock.calls[0]).toEqual(submit.mock.calls[1]);
    expect(submit).toHaveBeenCalledWith(
      "Review budget",
      expect.any(String),
      [],
      expect.objectContaining({ kind: "auto" }),
    );
  });
  it("selects the first mentioned bot and keeps unknown mentions and long text", async () => {
    const { bots } = await fixture();
    const body = "a".repeat(450) + " @nobody";
    const draft = captureDraft("@" + bots[1].name.replace(/\s/g, "") + " " + body, bots);
    expect(draft.bot.id).toBe(bots[1].id);
    expect(draft.body).toEqual(body);
  });
  it("shows a filterable @ bot list, inserts selection via keyboard or click, and routes submit to that bot", async () => {
    const { input, bots, api, onClose, onCreated } = await fixture();
    const submit = vi.spyOn(api, "createOutcomeIntake");
    const activeBots = bots.filter((b) => ["active", "running", "idle"].includes(b.status));
    expect(activeBots.length).toBeGreaterThanOrEqual(2);

    // Typing "@" opens the bot list with all active bots
    fireEvent.change(input, { target: { value: "@", selectionStart: 1 } });
    const listbox = screen.getByTestId("quick-capture-mention-list");
    expect(within(listbox).getAllByRole("option")).toHaveLength(activeBots.length);

    // Escape closes the mention list without closing QuickCapture
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByTestId("quick-capture-mention-list")).toBeNull();
    expect(onClose).not.toHaveBeenCalled();

    // Typing a query reopens and filters the list
    fireEvent.change(input, {
      target: {
        value: `@${activeBots[1].name.slice(0, 2)}`,
        selectionStart: 1 + activeBots[1].name.slice(0, 2).length,
      },
    });
    const filteredList = screen.getByTestId("quick-capture-mention-list");
    expect(within(filteredList).getByTestId(`quick-capture-mention-${activeBots[1].id}`)).toBeVisible();

    // Reopening full list and using ArrowDown + Enter inserts the second bot without submitting
    fireEvent.change(input, { target: { value: "@", selectionStart: 1 } });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "Enter" });
    const expectedHandle = activeBots[1].name.replace(/\s+/g, "");
    expect(input).toHaveValue(`@${expectedHandle} `);
    expect(screen.queryByTestId("quick-capture-mention-list")).toBeNull();
    expect(submit).not.toHaveBeenCalled();

    // Typing message body and pressing Enter submits to the mentioned bot
    fireEvent.change(input, {
      target: {
        value: `@${expectedHandle} Draft release notes`,
        selectionStart: `@${expectedHandle} Draft release notes`.length,
      },
    });
    fireEvent.keyDown(input, { key: "Enter" });
    await waitFor(() => expect(onCreated).toHaveBeenCalledOnce());
    expect(submit).toHaveBeenCalledWith(
      "Draft release notes",
      activeBots[1].name,
      [],
      expect.objectContaining({ botId: activeBots[1].id, botSpecified: true, kind: "auto" }),
    );
  });
  it("inserts the clicked bot when selecting from the @ mention list with mouse", async () => {
    const { input, bots } = await fixture();
    const activeBots = bots.filter((b) => ["active", "running", "idle"].includes(b.status));
    fireEvent.change(input, { target: { value: "Check @", selectionStart: 7 } });
    const option = screen.getByTestId(`quick-capture-mention-${activeBots[0].id}`);
    fireEvent.mouseDown(option);
    const expectedHandle = activeBots[0].name.replace(/\s+/g, "");
    expect(input).toHaveValue(`Check @${expectedHandle} `);
    expect(screen.queryByTestId("quick-capture-mention-list")).toBeNull();
  });
  it("keeps only New Bot and New group chat in the plus menu", async () => {
    const demo = new DemoWorkspaceApi("personal");
    const api: WorkspaceApi = Object.assign(demo, {
      createGroup: vi.fn().mockResolvedValue("ch-group-1"),
    });
    const bots = (await api.getClientBootstrap()).bots;
    const onClose = vi.fn();
    const onNavigate = vi.fn();
    render(
      <QuickCapture
        open
        onClose={onClose}
        onCreated={vi.fn()}
        onNavigate={onNavigate}
        api={api}
        bots={bots}
        paused={false}
        anchor={null}
        locale="en-US"
      />,
    );
    expect(screen.getByRole("button", { name: "New Bot" })).toBeVisible();
    expect(screen.getByRole("button", { name: "New group chat" })).toBeVisible();
    for (const removed of [
      "New goal",
      "New to-do",
      "Calendar",
      "Routines",
      "Decision Inbox",
      "Library",
      "Plugin Center",
    ]) {
      expect(screen.queryByRole("button", { name: removed })).toBeNull();
    }
    fireEvent.click(screen.getByRole("button", { name: "New group chat" }));
    expect(screen.getByRole("textbox", { name: "Group name" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "New group chat" }));
    fireEvent.click(screen.getByRole("button", { name: "New Bot" }));
    expect(onClose).toHaveBeenCalledOnce();
    expect(onNavigate).toHaveBeenCalledWith("bot");
  });
  it("aligns the pop-up top-left corner under the + button at full width", async () => {
    const anchor = document.createElement("button");
    vi.spyOn(anchor, "getBoundingClientRect").mockReturnValue({
      x: 212,
      y: 18,
      left: 212,
      right: 240,
      top: 18,
      bottom: 46,
      width: 28,
      height: 28,
      toJSON: () => ({}),
    });
    await fixture(anchor);
    const dialog = screen.getByRole("dialog");
    expect(Number.parseFloat(dialog.style.left)).toBe(212);
    expect(Number.parseFloat(dialog.style.width)).toBe(316);
    expect(Number.parseFloat(dialog.style.top)).toBe(52);
    expect(dialog.style.transformOrigin).toBe("top left");
  });
  it("renders thumbnails for images and typed file cards with 2-line wrapped names for attachments", async () => {
    const originalCreate = URL.createObjectURL;
    const originalRevoke = URL.revokeObjectURL;
    const createSpy = vi.fn(() => "blob:quick-capture-img");
    const revokeSpy = vi.fn();
    URL.createObjectURL = createSpy;
    URL.revokeObjectURL = revokeSpy;
    try {
      const { input } = await fixture();
      const imageFile = new File([new Uint8Array([137, 80, 78, 71])], "preview.png", {
        type: "image/png",
      });
      const pdfName = "20261226-very_long_requirements_specification_document_for_truncation_test.pdf";
      const pdfFile = new File([new Uint8Array([37, 80, 68, 70])], pdfName, {
        type: "application/pdf",
      });
      fireEvent.paste(input, { clipboardData: { files: [imageFile, pdfFile] } });

      const tray = await screen.findByTestId("quick-capture-attachments");
      const thumb = within(tray).getByRole("img", { name: "preview.png" });
      expect(thumb).toHaveAttribute("src", "blob:quick-capture-img");
      expect(createSpy).toHaveBeenCalledWith(imageFile);

      const fileCard = tray.querySelector("[data-quick-capture-file]") as HTMLElement;
      expect(fileCard).not.toBeNull();
      expect(fileCard.querySelector('[data-variant="pdf"]')).not.toBeNull();
      const nameEl = within(fileCard).getByText(pdfName);
      expect(nameEl).toHaveClass("bs-quick-capture-file-name");

      const attachmentsCss = readFileSync(
        resolve(__dirname, "../styles/attachments.css"),
        "utf8",
      );
      expect(attachmentsCss).toMatch(
        /\.bs-quick-capture-file-name\s*\{[^}]*-webkit-line-clamp:\s*2;[^}]*overflow-wrap:\s*anywhere;/s,
      );

      fireEvent.click(screen.getByRole("button", { name: "Remove preview.png" }));
      expect(screen.queryByRole("img", { name: "preview.png" })).toBeNull();
      expect(revokeSpy).toHaveBeenCalledWith("blob:quick-capture-img");
    } finally {
      URL.createObjectURL = originalCreate;
      URL.revokeObjectURL = originalRevoke;
    }
  });
  it("does not refocus the + button or open its shortcut tooltip after closing", async () => {
    const api = new DemoWorkspaceApi("personal");
    const bots = (await api.getClientBootstrap()).bots;
    let triggerEl: HTMLButtonElement | null = null;
    const renderWithState = (open: boolean) => (
      <TooltipProvider delayDuration={0}>
        <Tooltip content="Quick capture" shortcut="Ctrl+Shift+G">
          <button
            type="button"
            ref={(el) => {
              triggerEl = el;
            }}
          >
            +
          </button>
        </Tooltip>
        <QuickCapture
          open={open}
          onClose={() => {}}
          onCreated={() => {}}
          onNavigate={() => {}}
          api={api}
          bots={bots}
          paused={false}
          anchor={triggerEl}
          locale="en-US"
        />
      </TooltipProvider>
    );
    const { rerender } = render(renderWithState(false));
    rerender(renderWithState(true));
    expect(screen.getByRole("textbox")).toHaveFocus();
    rerender(renderWithState(false));
    expect(triggerEl).not.toBeNull();
    expect(triggerEl).not.toHaveFocus();
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
  it("routes explicit creation separately from triage", async () => {
    const fetchImpl = vi.fn(
      async () =>
        new Response(JSON.stringify({ id: "one", status: "active", kind: "note", title: "Test" })),
    );
    const api = new HttpWorkspaceApi({
      baseUrl: "https://example.invalid",
      getToken: () => null,
      fetchImpl,
    });
    for (const kind of ["standard", "todo", "auto"] as const) {
      await api.createOutcomeIntake("First\nSecond", "Bot", [], { kind, clientRequestId: kind });
      expect(fetchImpl).toHaveBeenLastCalledWith(
        "https://example.invalid/api/v0/outcomes" + (kind === "auto" ? "/intake" : ""),
        expect.objectContaining({
          method: "POST",
          body: expect.stringContaining(kind === "auto" ? '"text"' : '"kind":"' + kind + '"'),
        }),
      );
    }
  });
});

describe("Goal navigation", () => {
  it.each([
    ["zh-CN", ["目标", "日历", "资料库"], ["总览", "全部记录", "待我处理", "笔记"]],
    ["en-US", ["Goals", "Calendar", "Library"], ["Overview", "All Records", "Needs me", "Notes"]],
  ] as const)("shows Goals / Calendar / Library on top and four goal views in %s", async (locale, top, sub) => {
    const api = new DemoWorkspaceApi("personal");
    vi.spyOn(api, "listOutcomes").mockResolvedValue([]);
    render(
      <OutcomesView
        api={api}
        enterprisePaused={false}
        locale={locale}
        library={<p>library-body</p>}
      />,
    );
    const topNav = within(screen.getAllByRole("navigation")[0]);
    expect(topNav.getAllByRole("button").map((b) => b.textContent)).toEqual(top);
    const subNav = within(screen.getAllByRole("navigation")[1]);
    const subButtons = subNav.getAllByRole("button");
    expect(subButtons.map((b) => b.textContent)).toEqual(sub);
    for (const button of subButtons) {
      fireEvent.click(button);
      expect(button).toHaveAttribute("aria-pressed", "true");
    }
    await waitFor(() => expect(screen.getAllByRole("textbox")).toHaveLength(1));
    fireEvent.click(topNav.getByRole("button", { name: top[1] }));
    expect(screen.getAllByRole("navigation")).toHaveLength(1);
    fireEvent.click(topNav.getByRole("button", { name: top[2] }));
    expect(await screen.findByText("library-body")).toBeVisible();
  });
});

describe("Outcome live API", () => {
  const baseUrl = "https://example.invalid";
  const item = {
    id: "budget",
    title: "Budget",
    kind: "standard",
    revision: 7,
    status: "running",
    currentContractRevision: 1,
  };
  it("updates an empty goal list on reconnect and window focus without a refresh button", async () => {
    const fetchImpl = vi.fn(async (_url: RequestInfo | URL) => Response.json({ items: [] }));
    const loads = () => fetchImpl.mock.calls.filter(([url]) => String(url).includes("/outcomes?"));
    const api = new HttpWorkspaceApi({ baseUrl, getToken: () => null, fetchImpl });
    render(<OutcomesView api={api} enterprisePaused={false} locale="en-US" />);
    await waitFor(() => expect(loads()).toHaveLength(1));
    fireEvent(window, new Event("online"));
    await waitFor(() => expect(loads()).toHaveLength(2));
    fireEvent.focus(window);
    await waitFor(() => expect(loads()).toHaveLength(3));
  });

  it("requests archived items on every page and forwards opaque cursors unchanged", async () => {
    const fetchImpl = vi.fn(async (input: RequestInfo | URL) => {
      const q = new URL(String(input)).searchParams;
      expect(q.get("includeArchived")).toBe("true");
      if (!q.has("cursor")) return Response.json({ items: [item], nextCursor: "ab+/==" });
      expect(q.get("cursor")).toBe("ab+/==");
      return Response.json({ items: [{ ...item, id: "note", kind: "note", status: "archived" }] });
    });
    const api = new HttpWorkspaceApi({ baseUrl, getToken: () => null, fetchImpl });
    expect((await api.listOutcomes()).map((o) => o.id)).toEqual(["budget", "note"]);
    expect(fetchImpl).toHaveBeenCalledTimes(2);
  });
  it("allows approval of the new contract while previous tasks are running", async () => {
    const fetchImpl = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input));
      if (url.search) return Response.json({ items: [item] });
      if (url.pathname.endsWith("/thread"))
        return Response.json({ plannerTurns: [], reviewerTurns: [] });
      if (url.pathname.endsWith("/revisions/2"))
        return Response.json({
          revision: { id: "new", revision: 2, status: "pending_approval", goal_statement: "v2" },
          criteria: [],
        });
      if (url.pathname.endsWith("/revisions/1"))
        return Response.json({ revision: { goal_statement: "v1" }, criteria: [] });
      if (init?.method === "POST") return Response.json({});
      return Response.json({
        ...item,
        revisionsCount: 2,
        contractRevision: { id: "old", revision: 1, status: "approved", goalStatement: "v1" },
        workItems: [
          {
            id: "old-item",
            contractRevisionId: "old",
            title: "Previous task",
            status: "running",
            executorType: "agent",
          },
          {
            id: "new-item",
            contractRevisionId: "new",
            title: "New task",
            status: "queued",
            executorType: "agent",
          },
        ],
      });
    });
    const api = new HttpWorkspaceApi({ baseUrl, getToken: () => null, fetchImpl });
    render(<OutcomesView api={api} enterprisePaused={false} locale="en-US" />);
    fireEvent.click(await screen.findByRole("button", { name: /Budget/ }));
    const button = await screen.findByRole("button", { name: "Yes, approve" });
    expect(screen.getByText("v1 is still running. Approving switches to v2.")).toBeVisible();
    expect(screen.queryByText(/Previous task/)).toBeNull();
    fireEvent.click(button);
    await waitFor(() =>
      expect(fetchImpl).toHaveBeenCalledWith(
        baseUrl + "/api/v0/outcomes/budget/revisions/2/approve",
        expect.objectContaining({
          method: "POST",
          body: expect.stringContaining('"expectedRevision":7'),
        }),
      ),
    );
  });
  it("resolves the server's frozen option id and revision", async () => {
    const fetchImpl = vi.fn(async (input: RequestInfo | URL) => {
      if (String(input).includes("outcome-inbox"))
        return Response.json({
          items: [{ outcomeId: item.id, decisionId: "d", contractRevision: 2 }],
        });
      return Response.json({
        ...item,
        decisions: [
          {
            id: "d",
            problem_summary: "Confirm?",
            status: "open",
            options: [{ optionId: "o1", label: "Yes" }],
          },
        ],
      });
    });
    const api = new HttpWorkspaceApi({ baseUrl, getToken: () => null, fetchImpl });
    const [decision] = await api.listDecisions();
    await api.resolveDecision("d", ["Yes"], undefined, decision);
    expect(fetchImpl).toHaveBeenLastCalledWith(
      baseUrl + "/api/v0/decisions/d/resolve",
      expect.objectContaining({
        method: "POST",
        body: expect.stringContaining('"optionId":"o1","expectedContractRevision":2'),
      }),
    );
  });
});
