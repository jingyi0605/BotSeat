import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import {
  fileGlyphVariant,
  formatAttachmentSize,
  planImageRow,
  planImageRows,
} from "../features/chat/attachment-visuals";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import type { ChatMessage, PreviewDocumentTarget } from "../lib/types";

const originalCreateObjectURL = URL.createObjectURL;
const originalRevokeObjectURL = URL.revokeObjectURL;
let objectUrlSeq = 0;

beforeEach(() => {
  objectUrlSeq = 0;
  URL.createObjectURL = vi.fn(() => `blob:test/${++objectUrlSeq}`);
  URL.revokeObjectURL = vi.fn();
});

afterEach(() => {
  // Unmount while the object URL stubs are still installed: previews revoke on unmount.
  cleanup();
  URL.createObjectURL = originalCreateObjectURL;
  URL.revokeObjectURL = originalRevokeObjectURL;
  vi.restoreAllMocks();
});

async function openChat(
  api: DemoWorkspaceApi,
  options: { onPreviewAttachment?: (doc: PreviewDocumentTarget) => void } = {},
) {
  const { bots } = await api.getClientBootstrap();
  render(
    <TooltipProvider>
      <ChatView
        api={api}
        channelId="chan-attachments"
        channelKind="bot_dm"
        channelTitle="Atlas"
        bots={bots}
        locale="en-US"
        enterprisePaused={false}
        isEnterprise={false}
        onPreviewAttachment={options.onPreviewAttachment}
      />
    </TooltipProvider>,
  );
  return (await screen.findByPlaceholderText(/Atlas/)) as HTMLTextAreaElement;
}

describe("attachment visuals", () => {
  it("picks OutcomeGo's glyph variants by extension, then MIME type", () => {
    expect(fileGlyphVariant("Q4.pdf")).toBe("pdf");
    expect(fileGlyphVariant("budget.xlsx")).toBe("spreadsheet");
    expect(fileGlyphVariant("deck.pptx")).toBe("ppt");
    expect(fileGlyphVariant("brief.docx")).toBe("docx");
    expect(fileGlyphVariant("bundle.zip")).toBe("zip");
    expect(fileGlyphVariant("notes.md")).toBe("generic");
    expect(fileGlyphVariant("blob", "image/png")).toBe("image");
    expect(fileGlyphVariant("blob")).toBe("unknown");
    expect(formatAttachmentSize(658)).toBe("658B");
    expect(formatAttachmentSize(1.5 * 1024 * 1024)).toBe("1.5MB");
  });

  it("keeps every photo reachable by wrapping rows instead of folding them away", () => {
    const sizes = Array.from({ length: 7 }, () => ({ width: 1600, height: 1200 }));
    expect(planImageRow(sizes, 480).foldedCount).toBeGreaterThan(0);
    const rows = planImageRows(sizes, 480);
    expect(rows.reduce((total, row) => total + row.widths.length, 0)).toBe(7);
    for (const row of rows) {
      expect(row.height).toBeGreaterThanOrEqual(64);
      expect(row.widths.reduce((a, b) => a + b, 0) + (row.widths.length - 1) * 6).toBeLessThanOrEqual(480);
    }
  });
});

describe("sent message attachments", () => {
  it("renders sent photos as image tiles and other files as glyph cards outside the bubble", async () => {
    const api = new DemoWorkspaceApi("personal");
    const message: ChatMessage = {
      id: "msg-with-files",
      channelId: "chan-attachments",
      senderKind: "user",
      senderName: "You",
      content: "",
      createdAt: new Date().toISOString(),
      attachments: [
        { id: "a1", sha256: "a".repeat(64), name: "chart.png", mimeType: "image/png", byteSize: 4 },
        { id: "a2", sha256: "b".repeat(64), name: "brief.docx", mimeType: "application/octet-stream", byteSize: 2048 },
      ],
    };
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId: "chan-attachments", messages: [message] });
    const download = vi.spyOn(api, "downloadAsset").mockResolvedValue(new Uint8Array([1, 2, 3, 4]));
    const previews: PreviewDocumentTarget[] = [];
    await openChat(api, { onPreviewAttachment: (doc) => previews.push(doc) });

    const row = await screen.findByTestId("chat-message-msg-with-files");
    const tile = await within(row).findByRole("img", { name: "chart.png" });
    expect(tile).toHaveAttribute("src", expect.stringMatching(/^blob:test\//));
    expect(download).toHaveBeenCalledWith("a".repeat(64));
    expect(row.querySelector(".bs-message-bubble")).toBeNull();

    const card = within(row).getByRole("button", { name: "Open brief.docx" });
    expect(card.querySelector('.bs-file-glyph[data-variant="docx"]')).not.toBeNull();
    expect(within(card).getByText("2kB")).toBeVisible();
    await act(async () => {
      fireEvent.click(card);
    });
    expect(previews[0]).toMatchObject({ name: "brief.docx", assetSha256: "b".repeat(64) });
  });

  it("falls back to a file card when a sent photo cannot be fetched", async () => {
    const api = new DemoWorkspaceApi("personal");
    const message: ChatMessage = {
      id: "msg-broken-image",
      channelId: "chan-attachments",
      senderKind: "user",
      senderName: "You",
      content: "see attached",
      createdAt: new Date().toISOString(),
      attachments: [{ id: "c1", sha256: "c".repeat(64), name: "lost.png", mimeType: "image/png", byteSize: 10 }],
    };
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId: "chan-attachments", messages: [message] });
    vi.spyOn(api, "downloadAsset").mockRejectedValue(new Error("gone"));
    await openChat(api);

    const row = await screen.findByTestId("chat-message-msg-broken-image");
    await waitFor(() =>
      expect(within(row).getByText("lost.png").closest("[data-file-attachment-card]")).not.toBeNull(),
    );
    expect(within(row).queryByRole("img")).toBeNull();
    expect(within(row).getByText("see attached")).toBeVisible();
  });
});
