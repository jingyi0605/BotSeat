// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { readFileSync } from "node:fs";
// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import { attachmentCaption } from "../features/chat/ChatAttachments";
import {
  fileGlyphVariant,
  formatAttachmentSize,
  planImageRow,
  planImageRows,
  planSingleImage,
} from "../features/chat/attachment-visuals";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import {
  fileDragContainsFiles,
  filesFromClipboard,
  installFileDropNavigationGuard,
  pastedFileName,
} from "../lib/file-drop";
import type { ChatMessage, PreviewDocumentTarget } from "../lib/types";

declare const __dirname: string;

const originalCreateObjectURL = URL.createObjectURL;
it("hides only redundant file, image and video captions", () => {
  const files = ["report.md", "图.png", "clip.mp4"].map(name => ({ name }));
  for (const { name } of files) expect(attachmentCaption(name, files)).toBe("");
  expect(attachmentCaption("report.md\r\n图.png\nclip.mp4", files)).toBe("");
  expect(attachmentCaption("Read report.md", files)).toBe("Read report.md");
  expect(attachmentCaption("report.md")).toBe("report.md");
});
const originalRevokeObjectURL = URL.revokeObjectURL;
let objectUrlSeq = 0;

// jsdom lacks Blob#arrayBuffer; WebKit/WebView2 provide it natively.
if (typeof Blob.prototype.arrayBuffer !== "function") {
  Blob.prototype.arrayBuffer = function arrayBuffer(this: Blob) {
    return new Promise<ArrayBuffer>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result as ArrayBuffer);
      reader.onerror = () => reject(reader.error);
      reader.readAsArrayBuffer(this);
    });
  };
}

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

function clipboardWith(files: File[]) {
  return {
    files,
    items: files.map((file) => ({ kind: "file", type: file.type, getAsFile: () => file })),
    types: ["Files"],
    getData: () => "",
  };
}

function dragWith(files: File[]) {
  return { files, types: ["Files"], dropEffect: "none" as DataTransfer["dropEffect"] };
}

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

describe("file-drop helpers", () => {
  it("reads pasted files from `files`, falling back to clipboard items", () => {
    const shot = new File(["png"], "shot.png", { type: "image/png" });
    expect(filesFromClipboard({ files: [shot] as unknown as FileList, items: [] as unknown as DataTransferItemList })).toEqual([shot]);
    const viaItems = filesFromClipboard({
      files: [] as unknown as FileList,
      items: [
        { kind: "string", getAsFile: () => null },
        { kind: "file", getAsFile: () => shot },
      ] as unknown as DataTransferItemList,
    });
    expect(viaItems).toEqual([shot]);
    expect(filesFromClipboard(null)).toEqual([]);
  });

  it("names unnamed clipboard images and only treats OS file drags as file drops", () => {
    const unnamed = new File(["x"], "", { type: "image/png" });
    expect(pastedFileName(unnamed, new Date(2026, 11, 23, 9, 5, 7))).toBe("pasted-20261223-090507.png");
    expect(pastedFileName(new File(["x"], "report.pdf"))).toBe("report.pdf");
    expect(fileDragContainsFiles({ types: ["Files"] } as unknown as DataTransfer)).toBe(true);
    expect(fileDragContainsFiles({ types: ["text/plain"] } as unknown as DataTransfer)).toBe(false);
  });

  it("refuses stray file drops so the WebView never navigates to the dropped file", () => {
    const dispose = installFileDropNavigationGuard(window);
    const drop = new Event("drop", { cancelable: true }) as DragEvent;
    Object.defineProperty(drop, "dataTransfer", { value: { types: ["Files"] } });
    window.dispatchEvent(drop);
    expect(drop.defaultPrevented).toBe(true);
    const textDrop = new Event("drop", { cancelable: true }) as DragEvent;
    Object.defineProperty(textDrop, "dataTransfer", { value: { types: ["text/plain"] } });
    window.dispatchEvent(textDrop);
    expect(textDrop.defaultPrevented).toBe(false);
    dispose();
  });
});

describe("attachment visuals", () => {
  it("picks file glyph variants by extension, then MIME type", () => {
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

  it("caps single chat image thumbnails at 320x300 max bounds while preserving aspect ratio", () => {
    expect(planSingleImage({ width: 1600, height: 900 }, 560)).toEqual({ width: 320, height: 180 });
    expect(planSingleImage({ width: 2400, height: 600 }, 560)).toEqual({ width: 320, height: 80 });
    expect(planSingleImage({ width: 400, height: 800 }, 560)).toEqual({ width: 150, height: 300 });
    expect(planSingleImage({ width: 180, height: 120 }, 560)).toEqual({ width: 180, height: 120 });
    expect(planSingleImage(undefined, 560)).toEqual({ width: 320, height: 180 });
    expect(planSingleImage({ width: 1600, height: 900 }, 220)).toEqual({ width: 220, height: 124 });
    expect(planImageRows([{ width: 2200, height: 800 }], 560)).toEqual([
      { start: 0, height: 116, widths: [320] },
    ]);
  });

  it("keeps every photo reachable by wrapping rows instead of folding them away", () => {
    const sizes = Array.from({ length: 7 }, () => ({ width: 1600, height: 1200 }));
    expect(planImageRow(sizes, 480).foldedCount).toBeGreaterThan(0);
    const rows = planImageRows(sizes, 480);
    expect(rows.reduce((total, row) => total + row.widths.length, 0)).toBe(7);
    for (const row of rows) {
      expect(row.height).toBeGreaterThanOrEqual(64);
      expect(row.widths.reduce((a, b) => a + b, 0) + (row.widths.length - 1) * 6).toBeLessThanOrEqual(480);
      for (const w of row.widths) expect(w).toBeLessThanOrEqual(320);
    }
  });
});

describe("chat composer attachments", () => {
  it("appends a library follow-up to the draft once with the referenced attachment", async () => {
    const api = new DemoWorkspaceApi("personal");
    const { bots } = await api.getClientBootstrap();
    const props = { api, bots, channelId: "attachments", channelTitle: "Atlas", locale: "en-US", enterprisePaused: false, isEnterprise: false } as const;
    const queuedPrompt = { id: 123, text: "Explain the file", file: {
      name: "report.md", mimeType: "text/markdown", kind: "preuploaded" as const, uploadedAssetSha256: "c".repeat(64), byteSize: 20,
    } };
    const view = render(<TooltipProvider><ChatView {...props} /></TooltipProvider>);
    const input = await screen.findByPlaceholderText(/Atlas/);
    fireEvent.change(input, { target: { value: "Existing draft" } });
    view.rerender(<TooltipProvider><ChatView {...props} queuedPrompt={queuedPrompt} /></TooltipProvider>);
    view.rerender(<TooltipProvider><ChatView {...props} queuedPrompt={{ ...queuedPrompt }} /></TooltipProvider>);
    expect(input).toHaveValue("Existing draft\nExplain the file");
    expect(within(screen.getByTestId("composer-attachment-tray")).getAllByText("report.md")).toHaveLength(1);
  });
  it("pastes images and files into the composer as thumbnails and glyph cards", async () => {
    const api = new DemoWorkspaceApi("personal");
    const previews: PreviewDocumentTarget[] = [];
    const input = await openChat(api, { onPreviewAttachment: (doc) => previews.push(doc) });

    const shot = new File([new Uint8Array([137, 80, 78, 71])], "", { type: "image/png" });
    const pdf = new File(["%PDF-1.7"], "Q4 report.pdf", { type: "application/pdf" });
    const paste = fireEvent.paste(input, { clipboardData: clipboardWith([shot, pdf]) });
    expect(paste).toBe(false);

    const tray = within(await screen.findByTestId("composer-attachment-tray"));
    const thumb = await tray.findByRole("img");
    expect(thumb).toHaveAttribute("src", expect.stringMatching(/^blob:test\//));
    expect(thumb.getAttribute("alt")).toMatch(/^pasted-\d{8}-\d{6}\.png$/);
    const card = tray.getByText("Q4 report.pdf").closest("[data-composer-file]") as HTMLElement;
    expect(card.querySelector('.bs-file-glyph[data-variant="pdf"]')).not.toBeNull();
    expect(within(card).getByText("8B")).toBeVisible();
    expect(input).toHaveAttribute("placeholder", "Add a message, or hit send.");

    fireEvent.click(tray.getByRole("button", { name: /^Open pasted-/ }));
    expect(previews).toHaveLength(1);
    expect(previews[0]).toMatchObject({ mimeType: "image/png" });
    expect(previews[0].bytes).toEqual(new Uint8Array([137, 80, 78, 71]));

    fireEvent.click(tray.getByRole("button", { name: "Remove Q4 report.pdf" }));
    expect(tray.queryByText("Q4 report.pdf")).toBeNull();
    expect(tray.getAllByRole("img")).toHaveLength(1);
  });

  it("leaves plain text pastes to the textarea", async () => {
    const input = await openChat(new DemoWorkspaceApi("personal"));
    const paste = fireEvent.paste(input, {
      clipboardData: { files: [], items: [], types: ["text/plain"], getData: () => "hello" },
    });
    expect(paste).toBe(true);
    expect(screen.queryByTestId("composer-attachment-tray")).toBeNull();
  });

  it("shows the drop overlay over the conversation and adds dropped files", async () => {
    const input = await openChat(new DemoWorkspaceApi("personal"));
    const root = input.closest("[data-chat-drop-target]") as HTMLElement;
    const sheet = new File(["a,b\n1,2"], "budget.csv", { type: "text/csv" });

    fireEvent.dragEnter(root, { dataTransfer: dragWith([sheet]) });
    expect(await screen.findByText("Drop files to add to chat")).toBeVisible();
    fireEvent.drop(root, { dataTransfer: dragWith([sheet]) });
    expect(screen.queryByText("Drop files to add to chat")).toBeNull();

    const tray = within(await screen.findByTestId("composer-attachment-tray"));
    const card = tray.getByText("budget.csv").closest("[data-composer-file]") as HTMLElement;
    expect(card.querySelector('.bs-file-glyph[data-variant="spreadsheet"]')).not.toBeNull();
  });

  it("rejects pastes beyond the per-message attachment limit", async () => {
    const input = await openChat(new DemoWorkspaceApi("personal"));
    const files = Array.from({ length: 21 }, (_, i) => new File(["x"], `f${i}.txt`, { type: "text/plain" }));
    fireEvent.paste(input, { clipboardData: clipboardWith(files) });
    expect(await screen.findByText(/at most 20 attachments/)).toBeVisible();
    expect(screen.queryByTestId("composer-attachment-tray")).toBeNull();
  });
});

describe("sent message attachments", () => {
  it("renders Web desktop approval in the standard card area of the original chat", async () => {
    const desktopJob = vi.fn().mockResolvedValue({ devices: [{ id: "mac", name: "Studio Mac" }] });
    const api = Object.assign(new DemoWorkspaceApi("personal"), { desktopJob });
    const message: ChatMessage = {
      id: "web-job",
      channelId: "chan-attachments",
      senderKind: "bot",
      senderName: "Atlas",
      content: "python · report.xlsx",
      createdAt: new Date().toISOString(),
      metadata: { desktopJob: {
        engine: "python", fileName: "report.xlsx", script: "print(1)", inputs: [],
        state: "pending", webApproval: true,
      } },
    };
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId: "chan-attachments", messages: [message] });
    await openChat(api);
    const row = await screen.findByTestId("chat-message-web-job");
    const allow = await within(row).findByRole("button", { name: "Allow" });
    await within(row).findByText("Use “Studio Mac” to perform this action?");
    expect(allow.closest(".bs-message-footer .bs-card")).not.toBeNull();
    expect(row.querySelector(".bs-message-bubble")).toBeNull();
    fireEvent.click(allow);
    await waitFor(() => expect(desktopJob).toHaveBeenCalledWith("web-job", "approve", { deviceId: "mac" }));
  });

  it("renders sent photos as image tiles and other files as glyph cards outside the bubble", async () => {
    const api = new DemoWorkspaceApi("personal");
    const message: ChatMessage = {
      id: "msg-with-files",
      channelId: "chan-attachments",
      senderKind: "user",
      senderName: "You",
      content: "brief.docx",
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

  it("combines sent images and user text inside one unified message bubble while keeping files separate", async () => {
    const api = new DemoWorkspaceApi("personal");
    const message: ChatMessage = {
      id: "msg-image-with-caption",
      channelId: "chan-attachments",
      senderKind: "user",
      senderName: "You",
      content: "分析内容",
      createdAt: new Date().toISOString(),
      attachments: [
        { id: "img-1", sha256: "d".repeat(64), name: "shot.png", mimeType: "image/png", byteSize: 4 },
        { id: "doc-1", sha256: "e".repeat(64), name: "notes.docx", mimeType: "application/octet-stream", byteSize: 1024 },
      ],
    };
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId: "chan-attachments", messages: [message] });
    vi.spyOn(api, "downloadAsset").mockResolvedValue(new Uint8Array([1, 2, 3, 4]));
    await openChat(api);

    const row = await screen.findByTestId("chat-message-msg-image-with-caption");
    const tile = await within(row).findByRole("img", { name: "shot.png" });
    const bubble = row.querySelector('.bs-message-bubble[data-has-media="true"]') as HTMLElement | null;
    expect(bubble).not.toBeNull();
    expect(bubble!.contains(tile)).toBe(true);
    expect(within(bubble!).getByText("分析内容")).toBeVisible();

    const fileCard = within(row).getByText("notes.docx").closest("[data-file-attachment-card]") as HTMLElement | null;
    expect(fileCard).not.toBeNull();
    expect(bubble!.contains(fileCard)).toBe(false);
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

  it("collects images across separate chat messages into one gallery with distinct ids", async () => {
    const api = new DemoWorkspaceApi("personal");
    const messages: ChatMessage[] = [
      {
        id: "msg-img-1",
        channelId: "chan-attachments",
        senderKind: "bot",
        senderName: "Atlas",
        content: "image.png",
        createdAt: new Date(Date.now() - 2000).toISOString(),
        attachments: [
          { id: "shared-id", sha256: "1".repeat(64), name: "image.png", mimeType: "image/png", byteSize: 100 },
        ],
      },
      {
        id: "msg-img-2",
        channelId: "chan-attachments",
        senderKind: "bot",
        senderName: "Atlas",
        content: "image.png",
        createdAt: new Date(Date.now() - 1000).toISOString(),
        attachments: [
          { id: "shared-id", sha256: "2".repeat(64), name: "image.png", mimeType: "image/png", byteSize: 200 },
        ],
      },
    ];
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId: "chan-attachments", messages });
    vi.spyOn(api, "downloadAsset").mockResolvedValue(new Uint8Array([1, 2, 3, 4]));
    const previews: PreviewDocumentTarget[] = [];
    await openChat(api, { onPreviewAttachment: (doc) => previews.push(doc) });

    const secondRow = await screen.findByTestId("chat-message-msg-img-2");
    await within(secondRow).findByRole("img", { name: "image.png" });
    fireEvent.click(within(secondRow).getByRole("button", { name: "Open image.png" }));

    expect(previews).toHaveLength(1);
    expect(previews[0].gallery).toHaveLength(2);
    expect(previews[0].gallery?.map((item) => item.assetSha256)).toEqual(["1".repeat(64), "2".repeat(64)]);
    expect(previews[0].gallery?.[0].id).not.toBe(previews[0].gallery?.[1].id);
    expect(previews[0].id).toBe(previews[0].gallery?.[1].id);
  });

  it("includes all pending composer images in the preview gallery", async () => {
    const api = new DemoWorkspaceApi("personal");
    const previews: PreviewDocumentTarget[] = [];
    const input = await openChat(api, { onPreviewAttachment: (doc) => previews.push(doc) });

    const first = new File([new Uint8Array([1, 2])], "first.png", { type: "image/png" });
    const second = new File([new Uint8Array([3, 4])], "second.png", { type: "image/png" });
    fireEvent.paste(input, { clipboardData: clipboardWith([first, second]) });

    const tray = within(await screen.findByTestId("composer-attachment-tray"));
    fireEvent.click(tray.getByRole("button", { name: "Open second.png" }));
    expect(previews).toHaveLength(1);
    expect(previews[0].gallery?.map((item) => item.name)).toEqual(["first.png", "second.png"]);
    expect(previews[0].id).toBe(previews[0].gallery?.[1].id);
  });

  it("omits empty footers and empty bodies, marks group/attachment rows, and anchors actions to text bubbles", async () => {
    const api = new DemoWorkspaceApi("personal");
    const messages: ChatMessage[] = [
      {
        id: "msg-user",
        channelId: "chan-attachments",
        senderKind: "user",
        senderName: "You",
        content: "生成报告",
        createdAt: new Date(Date.now() - 4000).toISOString(),
      },
      {
        id: "msg-job-only",
        channelId: "chan-attachments",
        senderKind: "bot",
        senderName: "Atlas",
        content: "python · report.docx",
        createdAt: new Date(Date.now() - 3000).toISOString(),
        metadata: {
          desktopJob: {
            engine: "python",
            fileName: "report.docx",
            script: "print(1)",
            inputs: [],
            state: "completed",
            webApproval: false,
          },
        },
      },
      {
        id: "msg-file-only",
        channelId: "chan-attachments",
        senderKind: "bot",
        senderName: "Atlas",
        content: "report.docx",
        createdAt: new Date(Date.now() - 2000).toISOString(),
        attachments: [
          { id: "f1", sha256: "a".repeat(64), name: "report.docx", mimeType: "application/octet-stream", byteSize: 4096 },
        ],
      },
      {
        id: "msg-file-and-text",
        channelId: "chan-attachments",
        senderKind: "bot",
        senderName: "Atlas",
        content: "报告已生成，请查收。",
        createdAt: new Date(Date.now() - 1000).toISOString(),
        attachments: [
          { id: "f2", sha256: "b".repeat(64), name: "summary.pdf", mimeType: "application/pdf", byteSize: 2048 },
        ],
      },
    ];
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({ channelId: "chan-attachments", messages });
    await openChat(api);

    const userRow = await screen.findByTestId("chat-message-msg-user");
    const jobRow = await screen.findByTestId("chat-message-msg-job-only");
    const fileOnlyRow = await screen.findByTestId("chat-message-msg-file-only");
    const combinedRow = await screen.findByTestId("chat-message-msg-file-and-text");

    expect(userRow).toHaveAttribute("data-group-start", "true");
    expect(userRow.querySelector(".bs-message-footer")).toBeNull();

    // Footer-only desktop job row omits empty .bs-message-body
    expect(jobRow).toHaveAttribute("data-group-start", "true");
    expect(jobRow.querySelector(".bs-message-body")).toBeNull();
    expect(jobRow.querySelector(".bs-message-footer")).not.toBeNull();

    // Attachment-only continuation row is tagged and omits empty footer
    expect(fileOnlyRow).not.toHaveAttribute("data-group-start");
    expect(fileOnlyRow).toHaveAttribute("data-attachment-only", "true");
    expect(fileOnlyRow.querySelector(".bs-message-footer")).toBeNull();

    // Combined file + text assistant row keeps file card above the bubble and places
    // its persistent action + timestamp bar beneath the message content.
    expect(combinedRow.querySelector(".bs-message-footer")).toBeNull();
    const anchor = combinedRow.querySelector(".bs-message-bubble-anchor");
    expect(anchor).not.toBeNull();
    expect(anchor?.querySelector(".bs-message-bubble")).not.toBeNull();
    expect(anchor?.querySelector(".bs-message-actions")).toBeNull();
    expect(anchor?.querySelector(".bs-message-file-card")).toBeNull();
    const assistantActions = combinedRow.querySelector('.bs-message-actions[data-role="assistant"]');
    expect(assistantActions).not.toBeNull();
    expect(assistantActions?.querySelector("time.bs-message-action-time")).not.toBeNull();
  });

  it("keeps assistant text bubbles transparent by default and highlights them only when context menu is open", () => {
    const css: string = readFileSync(resolve(__dirname, "../styles/chat-transcript.css"), "utf8");
    const assistantRule = /\.bs-message-bubble\[data-role="assistant"\]\s*\{([^}]+)\}/.exec(css)?.[1] ?? "";
    expect(assistantRule).toContain("background: transparent");
    expect(assistantRule).toContain("box-shadow: none");
    expect(css).toContain('[data-context-menu-open="true"] .bs-message-bubble[data-role="assistant"]');
    expect(css).toContain("background-color: var(--chat-bot-context-bg)");
    expect(css).toContain('.bs-message-row + .bs-message-row[data-group-start="true"]');
  });

  it("right-aligns user media/file bubbles and provides high-contrast text selection on user bubbles", () => {
    const transcriptCss: string = readFileSync(resolve(__dirname, "../styles/chat-transcript.css"), "utf8");
    const attachmentsCss: string = readFileSync(resolve(__dirname, "../styles/attachments.css"), "utf8");

    const userActionsRule = /\.bs-message-with-actions\[data-role="user"\]\s*\{([^}]+)\}/.exec(transcriptCss)?.[1] ?? "";
    expect(userActionsRule).toContain("align-items: flex-end");

    expect(attachmentsCss).toContain('.bs-message-bubble[data-role="user"][data-has-media="true"] .bs-message-bubble-media');
    expect(attachmentsCss).toContain('.bs-message-bubble[data-role="user"][data-has-media="true"] .bs-message-image-row');
    expect(attachmentsCss).toContain('.bs-message-bubble[data-role="user"][data-has-media="true"] .bs-message-bubble-caption');

    expect(transcriptCss).toContain("user-select: text");
    expect(transcriptCss).toContain("--message-user-selection-bg");
    expect(transcriptCss).toContain("--message-user-selection-fg");
    expect(transcriptCss).toContain('.bs-message-bubble[data-role="user"] *::selection');
  });
});
