import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { BotDockApp, type BotDockStateView } from "../surfaces/botdock/BotDockApp";

const state: BotDockStateView = {
  accountScope: "personal|local|u1",
  locale: "en-US",
  appearance: "light",
  bots: [],
  roster: [
    { id: "bot-aria", name: "Aria" },
    { id: "bot-dev", name: "Dev Helper" },
  ],
  outcomes: null,
};

const renderComposer = (props: Partial<Parameters<typeof BotDockApp>[0]> = {}) =>
  render(<BotDockApp surface="composer" initialState={state} {...props} />);

const input = () => screen.getByRole("textbox") as HTMLTextAreaElement;

describe("BotDock composer (OutcomeGo composer rules)", () => {
  it("sends to the main Bot on Enter and keeps Shift+Enter for a new line", async () => {
    const onSend = vi.fn().mockResolvedValue(undefined);
    renderComposer({ onSend });
    fireEvent.change(input(), { target: { value: "hello" } });
    fireEvent.keyDown(input(), { key: "Enter", shiftKey: true });
    expect(onSend).not.toHaveBeenCalled();
    fireEvent.keyDown(input(), { key: "Enter" });
    await waitFor(() =>
      expect(onSend).toHaveBeenCalledWith({
        botId: "bot-aria",
        mode: "chat",
        content: "hello",
        droppedIds: [],
        botSpecified: false,
      }),
    );
    await waitFor(() => expect(input().value).toBe(""));
  });

  it("an @Bot typed in the text picks the recipient and is removed from the message", async () => {
    const onSend = vi.fn().mockResolvedValue(undefined);
    renderComposer({ onSend });
    fireEvent.change(input(), { target: { value: "@" } });
    // The list opens while an @ is being typed; Enter picks the highlighted Bot, it does not send.
    expect(screen.getAllByRole("option")).toHaveLength(2);
    fireEvent.keyDown(input(), { key: "ArrowDown" });
    fireEvent.keyDown(input(), { key: "Enter" });
    expect(onSend).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /To Dev Helper/ })).toBeInTheDocument();
    fireEvent.change(input(), { target: { value: "ship it" } });
    fireEvent.keyDown(input(), { key: "Enter" });
    await waitFor(() =>
      expect(onSend).toHaveBeenCalledWith(
        expect.objectContaining({ botId: "bot-dev", content: "ship it" }),
      ),
    );
  });

  it("Tab toggles goal mode and the send carries the outcome mode", async () => {
    const onSend = vi.fn().mockResolvedValue(undefined);
    renderComposer({ onSend });
    expect(screen.getByRole("button", { name: "Chat" })).toHaveAttribute("aria-pressed", "false");
    fireEvent.keyDown(input(), { key: "Tab" });
    expect(screen.getByRole("button", { name: "Note mode" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.change(input(), { target: { value: "reach 1k users" } });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() =>
      expect(onSend).toHaveBeenCalledWith(expect.objectContaining({ mode: "outcome" })),
    );
  });

  it("a failed send keeps the draft and shows the failure; Escape closes the list before the panel", async () => {
    const onSend = vi.fn().mockRejectedValue(new Error("offline"));
    const onCloseComposer = vi.fn();
    renderComposer({ onSend, onCloseComposer });
    fireEvent.change(input(), { target: { value: "hello" } });
    fireEvent.keyDown(input(), { key: "Enter" });
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("offline"));
    expect(input().value).toBe("hello");

    fireEvent.click(screen.getByRole("button", { name: /To Aria/ }));
    expect(screen.getByRole("listbox")).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    expect(onCloseComposer).not.toHaveBeenCalled();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onCloseComposer).toHaveBeenCalledTimes(1);
  });

  it("staged files wait under the input, can be removed, and are sent by id", async () => {
    const onSend = vi.fn().mockResolvedValue(undefined);
    renderComposer({
      onSend,
      initialDroppedFiles: [
        { id: "f1", fileName: "receipt.pdf", mimeType: "application/pdf", byteSize: 2048 },
        { id: "f2", fileName: "notes.txt", mimeType: "text/plain", byteSize: 10 },
      ],
    });
    expect(screen.getByText("receipt.pdf")).toBeInTheDocument();
    fireEvent.click(screen.getAllByRole("button", { name: "Remove attachment" })[1]!);
    expect(screen.queryByText("notes.txt")).not.toBeInTheDocument();
    // Files alone are a message
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() =>
      expect(onSend).toHaveBeenCalledWith(
        expect.objectContaining({ content: "", droppedIds: ["f1"] }),
      ),
    );
  });

  it("shows the empty state when there is no Bot to write to", () => {
    renderComposer({ initialState: { ...state, roster: [] } });
    expect(screen.getByText("No Bots to send to yet")).toBeInTheDocument();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
  });

  it("renders standby capsule with side mirroring and shrinks toward the composer anchor", () => {
    const bottomRight = render(
      <BotDockApp
        surface="dock"
        initialState={state}
        initialSide="right"
        initialComposerAnchor={{ right: true, bottom: true }}
      />,
    );

    const frame = bottomRight.container.querySelector(".dock-frame");
    const dropTarget = bottomRight.container.querySelector(".dock-drop-target");
    expect(frame).toHaveAttribute("data-standby", "true");
    expect(frame).toHaveAttribute("data-dock-side", "right");
    expect(dropTarget).toHaveAttribute("data-composer-open", "true");
    expect(dropTarget).toHaveAttribute("data-composer-x", "right");
    expect(dropTarget).toHaveAttribute("data-composer-y", "top");
    bottomRight.unmount();

    const topLeft = render(
      <BotDockApp
        surface="dock"
        initialState={state}
        initialSide="left"
        initialComposerAnchor={{ right: false, bottom: false }}
      />,
    );
    expect(topLeft.container.querySelector(".dock-frame")).toHaveAttribute("data-dock-side", "left");
    expect(topLeft.container.querySelector(".dock-drop-target")).toHaveAttribute(
      "data-composer-x",
      "left",
    );
    expect(topLeft.container.querySelector(".dock-drop-target")).toHaveAttribute(
      "data-composer-y",
      "bottom",
    );
  });
});
