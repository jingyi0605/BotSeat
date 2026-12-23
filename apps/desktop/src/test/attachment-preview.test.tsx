// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { readFileSync } from "node:fs";
// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { resolve } from "node:path";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import JSZip from "jszip";
import { AttachmentPreviewModal, imageBounds, sanitizeDocxHtml } from "../features/preview/AttachmentPreviewModal";
import { AssetActions } from "../features/preview/AssetActions";
import type { HostBridge } from "../lib/host-bridge";
import { HttpWorkspaceApi, type WorkspaceApi } from "../lib/api-client";
import type { PreviewDocumentTarget } from "../lib/types";

declare const __dirname: string;

const original = URL.createObjectURL;
const revoke = URL.revokeObjectURL;
const buffer = (value: string) => new TextEncoder().encode(value);
const bytes = buffer("# 统计报告\n\n**分组**\n\n| 名称 | 用量 |\n| --- | --- |\n| A | 42 |");
const md = { id: "notes", name: "report.md", mimeType: "application/octet-stream", bytes };
const props = { open: true, locale: "en-US", appearance: "light", onOpenChange: vi.fn() } as const;
const word = {
  id: "word", name: "report.docx", assetSha256: "3".repeat(64),
  mimeType: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
};
async function wordBytes(legacyParagraphs?: string) {
  const zip = new JSZip();
  const body = legacyParagraphs ?? "<w:p><w:r><w:t>Report body</w:t></w:r></w:p>";
  const documentXml = '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>' + body + "</w:body></w:document>";
  zip.file("word/document.xml", documentXml, { createFolders: !legacyParagraphs });
  zip.file("_rels/.rels", '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>', { createFolders: false });
  zip.file("[Content_Types].xml", '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>');
  return zip.generateAsync({ type: "uint8array", compression: "DEFLATE" });
}
beforeEach(() => {
  props.onOpenChange.mockReset();
  URL.createObjectURL = vi.fn(() => "blob:preview");
  URL.revokeObjectURL = vi.fn();
});
afterEach(async () => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  await Promise.resolve();
  URL.createObjectURL = original;
  URL.revokeObjectURL = revoke;
});

describe("Attachment preview", () => {
  it("rebuilds legacy BotSeat report blocks without interpreting cell text as HTML", async () => {
    const lines = ["Report", "Section", "- Alpha", "- Beta", "4. Four", "5. Five",
      "| Name | Count |", "|---|---|", "| &lt;img src=x&gt; \\| A | 42 |", "| extra | row | preserved |"];
    const paragraphs = lines.map((line, i) =>
      '<w:p><w:r>' + (i < 2 ? "<w:rPr><w:b/></w:rPr>" : "") + "<w:t>" + line + "</w:t></w:r></w:p>",
    ).join("");
    const original = await wordBytes(paragraphs);
    render(<AttachmentPreviewModal {...props} doc={{ ...word, bytes: original }} />);
    const page = await screen.findByTestId("preview-docx-view", {}, { timeout: 4000 });
    expect(page).toHaveClass("bs-office-word");
    expect(page.querySelector("h1")).toHaveTextContent("Report");
    expect(page.querySelector("h2")).toHaveTextContent("Section");
    expect(page.querySelectorAll("ul li")).toHaveLength(2);
    expect(page.querySelectorAll("ol li")).toHaveLength(2);
    expect(page.querySelector("ol")).toHaveAttribute("start", "4");
    expect(page.querySelector("th")).toHaveTextContent("Name");
    expect(page.querySelector("td")).toHaveTextContent("<img src=x> | A");
    expect(page.querySelector("img")).toBeNull();
    expect(page).toHaveTextContent("| extra | row | preserved |");
    expect(screen.queryByTestId("asset-external-actions")).toBeNull();
  });

  it("keeps literal Word paragraphs and safe merged cells in regular documents", () => {
    const literal = "<p><strong>Title</strong></p><p>- literal</p><p>| a | b |</p><p>|---|---|</p><p>| x | y |</p>";
    expect(sanitizeDocxHtml(literal)).toBe(literal);
    const html = sanitizeDocxHtml('<table><tr><td colspan="2" onclick="bad()" rowspan="evil">ok</td></tr></table>');
    expect(html).toContain('<td colspan="2">ok</td>');
  });

  it("places the native Word icon and application menu between reply and download on desktop", async () => {
    const icon = "data:image/png;base64,AA==";
    const assetApplications = vi.fn().mockResolvedValue([
      { id: "a".repeat(64), name: "Microsoft Word", preferred: true, icon },
    ]);
    const openAsset = vi.fn().mockResolvedValue({});
    const bridge = { isDesktop: true, assetApplications, openAsset } as unknown as HostBridge;
    const doc = { ...word, bytes: await wordBytes(), onReply: vi.fn() };
    render(<AttachmentPreviewModal {...props} doc={doc} bridge={bridge} />);
    const primary = await screen.findByRole("button", { name: "Open with Microsoft Word" });
    expect(primary.querySelector("img")).toHaveAttribute("src", icon);
    const picker = screen.getByTestId("asset-external-actions");
    expect(picker.previousElementSibling).toBe(screen.getByRole("button", { name: "Reply" }));
    expect(picker.nextElementSibling).toBe(screen.getByRole("link", { name: "Download" }));
    fireEvent.click(primary);
    expect(openAsset).toHaveBeenCalledWith(expect.objectContaining({ fileName: word.name, mode: "default" }));
    const button = screen.getByRole("button", { name: "Open With..." });
    await waitFor(() => expect(button).toBeEnabled());
    fireEvent.keyDown(button, { key: "Enter" });
    expect(await screen.findByRole("menuitem", { name: /Microsoft Word/ })).toBeVisible();
    expect(assetApplications).toHaveBeenCalledTimes(2);
  });

  it("opens a generated Word document and keeps the original available for download", async () => {
    const downloadAsset = vi.fn().mockResolvedValue(await wordBytes());
    render(<AttachmentPreviewModal {...props} doc={word} api={{ downloadAsset } as unknown as WorkspaceApi} />);
    expect(await screen.findByTestId("preview-docx-view", {}, { timeout: 4000 })).toHaveTextContent("Report body");
    expect(downloadAsset).toHaveBeenCalledWith(word.assetSha256);
    expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute("download", word.name);
  });

  it("retries the download without reopening the preview after an HTTP error", async () => {
    const downloadAsset = vi.fn().mockRejectedValueOnce({ status: 503 }).mockResolvedValue(await wordBytes());
    render(<AttachmentPreviewModal {...props} doc={word} api={{ downloadAsset } as unknown as WorkspaceApi} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("503");
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByTestId("preview-docx-view")).toHaveTextContent("Report body");
    expect(downloadAsset).toHaveBeenCalledTimes(2);
    expect(downloadAsset).toHaveBeenLastCalledWith(word.assetSha256, { refresh: true });
  });

  it("keeps a download action after a network error and retries through the trusted API", async () => {
    const originalBytes = await wordBytes();
    const click = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    const fetchImpl = vi.fn().mockRejectedValueOnce(new TypeError("offline"))
      .mockResolvedValueOnce(new Response(new Uint8Array(originalBytes)));
    const api = new HttpWorkspaceApi({ baseUrl: "https://chat.example", getToken: () => "test-token", fetchImpl });
    render(<AttachmentPreviewModal {...props} doc={word} api={api} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("Attachment download failed");
    fireEvent.click(screen.getByRole("button", { name: "Download" }));
    await waitFor(() => expect(click).toHaveBeenCalledTimes(1));
    expect(fetchImpl).toHaveBeenLastCalledWith("https://chat.example/api/v0/assets/" + word.assetSha256,
      expect.objectContaining({ cache: "no-store", redirect: "error", credentials: "include" }));
    expect(await screen.findByTestId("preview-docx-view")).toHaveTextContent("Report body");
  });

  it("reads small Word documents when the browser blocks the preview worker", async () => {
    vi.stubGlobal("Worker", class {
      constructor() { throw new Error("Worker blocked"); }
    });
    render(<AttachmentPreviewModal {...props} doc={{ ...word, bytes: await wordBytes() }} />);
    expect(await screen.findByTestId("preview-docx-view")).toHaveTextContent("Report body");
  });

  it("keeps a byte-based Word preview if object URL creation fails", async () => {
    vi.mocked(URL.createObjectURL).mockImplementationOnce(() => { throw new Error("Blob URL disabled"); });
    const original = await wordBytes();
    render(<AttachmentPreviewModal {...props} doc={{ ...word, bytes: original }} />);
    expect(await screen.findByTestId("preview-docx-view")).toHaveTextContent("Report body");
    const href = screen.getByRole("link", { name: "Download" }).getAttribute("href")!;
    expect(atob(href.split(",")[1])).toBe(String.fromCharCode(...original));
  });

  it("opens a chat attachment stored with only an asset reference", async () => {
    const fetchImpl = vi.fn()
      .mockResolvedValueOnce(Response.json({ messages: [{ id: "report", metadata: {
        attachments: [{ assetRef: "asset:" + word.assetSha256, fileName: word.name, mimeType: word.mimeType }],
      } }] }))
      .mockResolvedValueOnce(new Response(new Uint8Array(await wordBytes())));
    const api = new HttpWorkspaceApi({ baseUrl: "https://chat.example", getToken: () => "test-token", fetchImpl });
    const history = await api.getChannelDetail("channel");
    const file = history.messages[0].attachments![0];
    expect(file.sha256).toBe(word.assetSha256);
    render(<AttachmentPreviewModal {...props} doc={{ ...file, assetSha256: file.sha256 }} api={api} />);
    expect(await screen.findByTestId("preview-docx-view")).toHaveTextContent("Report body");
  });

  it.each([[401, "session expired"], [403, "permission"], [404, "not found"]] as const)(
    "shows the download status and reason for HTTP %s", async (status, reason) => {
      const downloadAsset = vi.fn().mockRejectedValue({ status });
      render(<AttachmentPreviewModal {...props} doc={word} api={{ downloadAsset } as unknown as WorkspaceApi} />);
      const alert = await screen.findByRole("alert");
      expect(alert).toHaveTextContent(reason);
      expect(alert).toHaveTextContent(String(status));
    },
  );

  it("distinguishes invalid Word data and retries parsing without a second download", async () => {
    const downloadAsset = vi.fn().mockResolvedValue(buffer("bad"));
    render(<AttachmentPreviewModal {...props} doc={word} api={{ downloadAsset } as unknown as WorkspaceApi} />);
    expect(await screen.findByRole("alert")).toHaveTextContent("could not be parsed");
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("could not be parsed");
    expect(downloadAsset).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute("download", word.name);
  });
  it("sends session credentials only to the current server and refuses download redirects", async () => {
    const fetchImpl = vi.fn().mockResolvedValue(new Response("file"));
    const api = new HttpWorkspaceApi({
      baseUrl: "https://chat.example",
      getToken: () => "test-token",
      fetchImpl,
    });
    await expect(api.downloadAsset("https://other.example/attachment")).rejects.toMatchObject({
      code: "untrusted_asset_url",
    });
    expect(fetchImpl).not.toHaveBeenCalled();
    await api.downloadAsset("/api/v0/assets/sample");
    expect(fetchImpl).toHaveBeenCalledWith(
      "https://chat.example/api/v0/assets/sample",
      expect.objectContaining({
        headers: { Authorization: "Bearer test-token" },
        redirect: "error",
      }),
    );
  });

  it("allocates the whole scaled and rotated image within the scroll area", () => {
    expect(imageBounds(1600, 800, 800, 600, 0, 4)).toEqual({
      width: 3200,
      height: 1600,
      boxWidth: 3200,
      boxHeight: 1600,
    });
    expect(imageBounds(1600, 800, 800, 600, 90, 4)).toEqual({
      width: 2400,
      height: 1200,
      boxWidth: 1200,
      boxHeight: 2400,
    });
  });

  it("extends a spreadsheet selection using Shift, copies TSV and reports blocked clipboard access", async () => {
    render(
      <AttachmentPreviewModal {...props} doc={{ ...md, name: "data.csv", bytes: buffer("x,y\n1,2\n3,4") }} />,
    );
    const table = await screen.findByRole("table", {}, { timeout: 4000 });
    fireEvent.keyDown(table, { key: "ArrowDown" });
    fireEvent.keyDown(table, { key: "ArrowRight", shiftKey: true });
    fireEvent.keyDown(table, { key: "ArrowDown", shiftKey: true });
    expect(table.querySelectorAll('[aria-selected="true"]')).toHaveLength(4);
    const setData = vi.fn();
    fireEvent.copy(table, { clipboardData: { setData } });
    expect(setData).toHaveBeenCalledWith("text/plain", "1\t2\n3\t4");
    fireEvent.click(screen.getByRole("button", { name: "Copy selection" }));
    await screen.findByText("Unable to copy the selected cells");
  });
  it("renders a Markdown file instead of a code fence, keeps its original download and replies to the message", async () => {
    const onReply = vi.fn();
    render(<AttachmentPreviewModal {...props} doc={{ ...md, onReply }} />);
    await screen.findByRole("heading", { name: "统计报告" });
    expect(screen.getByText("42")).toBeVisible();
    expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute("download", md.name);
    expect(screen.queryByTestId("asset-external-actions")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Reply" }));
    expect(props.onOpenChange).toHaveBeenCalledWith(false);
    expect(onReply).toHaveBeenCalledOnce();
  });

  it("opens chat, library and image previews in the same window without a layout override", async () => {
    const downloadAsset = vi.fn().mockResolvedValue(new Uint8Array([1]));
    const api = { downloadAsset } as unknown as WorkspaceApi;
    const docs: PreviewDocumentTarget[] = [
      { ...md, onReply: vi.fn() },
      { ...md, libraryItemId: "lib-1" },
      { id: "img", name: "pic.png", assetSha256: "i", mimeType: "image/png" },
    ];
    for (const doc of docs) {
      const view = render(<AttachmentPreviewModal {...props} api={api} doc={doc} />);
      await screen.findByTestId("attachment-preview-modal");
      const window = document.querySelector(".bs-preview-window")!;
      expect(window).not.toBeNull();
      expect(window.hasAttribute("data-layout")).toBe(false);
      view.unmount();
    }
  });

  it("uses the library asset returned by materialization and recognizes Markdown MIME", async () => {
    const downloadAsset = vi.fn().mockResolvedValue(bytes);
    const api = {
      materializeLibraryItem: vi.fn().mockResolvedValue({ assetSha256: "sha" }),
      downloadAsset,
    } as unknown as WorkspaceApi;
    render(
      <AttachmentPreviewModal
        {...props}
        api={api}
        doc={{ id: "lib", libraryItemId: "lib", name: "report", mimeType: "text/markdown; charset=UTF-8" }}
      />,
    );
    await screen.findByRole("heading", { name: "统计报告" });
    expect(downloadAsset).toHaveBeenCalledWith("sha");
  });

  it("cycles through the image filmstrip, updates actions and releases session URLs", async () => {
    const replyA = vi.fn();
    const replyB = vi.fn();
    const gallery: PreviewDocumentTarget[] = [
      { id: "a", name: "a.png", assetSha256: "a", mimeType: "image/png", onReply: replyA },
      { id: "b", name: "b.png", assetSha256: "b", mimeType: "image/png", onReply: replyB },
    ];
    const downloadAsset = vi.fn().mockResolvedValue(new Uint8Array([1]));
    const api = { downloadAsset } as unknown as WorkspaceApi;
    const { unmount } = render(
      <AttachmentPreviewModal {...props} api={api} doc={{ ...gallery[1], gallery }} />,
    );
    await screen.findByRole("img", { name: "b.png" });
    fireEvent.keyDown(window, { key: "ArrowRight" });
    await screen.findByRole("img", { name: "a.png" });
    expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute("download", "a.png");
    fireEvent.click(screen.getByRole("button", { name: "Reply" }));
    expect(replyA).toHaveBeenCalledOnce();
    expect(replyB).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "View media 2 of 2" }));
    await screen.findByRole("img", { name: "b.png" });
    expect(downloadAsset).toHaveBeenCalledTimes(2);
    unmount();
    await waitFor(() => expect(URL.revokeObjectURL).toHaveBeenCalledTimes(2));
  });

  it("enforces a 4:3 landscape aspect ratio on the shared preview window", () => {
    const previewCss: string = readFileSync(resolve(__dirname, "../features/preview/preview.css"), "utf8");
    const windowRule = /\.bs-preview-window\s*\{([^}]+)\}/.exec(previewCss)?.[1] ?? "";
    expect(windowRule).toContain("aspect-ratio: 4 / 3");
    expect(windowRule).toContain("* 4 / 3");
    expect(windowRule).toContain("* 3 / 4");
  });

  it("formats JSON, retains invalid data and keeps HTML attachments inert", async () => {
    const { rerender } = render(
      <AttachmentPreviewModal
        {...props}
        doc={{ ...md, id: "j", name: "data.json", bytes: buffer('{"test":1}') }}
      />,
    );
    expect((await screen.findByTestId("preview-code-view")).textContent).toContain('\n  "test": 1');
    rerender(
      <AttachmentPreviewModal
        {...props}
        doc={{ ...md, id: "bad", name: "bad.json", bytes: buffer("{typo") }}
      />,
    );
    await screen.findByText("{typo");
    rerender(
      <AttachmentPreviewModal
        {...props}
        doc={{ ...md, id: "html", name: "demo.html", bytes: buffer("<script>alert(1)</script>") }}
      />,
    );
    const view = await screen.findByTestId("preview-code-view");
    expect(view.querySelector("iframe,script")).toBeNull();
  });

  it("offers a download for unrecognized formats and malformed documents", async () => {
    const { rerender } = render(<AttachmentPreviewModal {...props} doc={{ ...md, name: "archive.zip" }} />);
    await screen.findByText(/Inline preview is unavailable/);
    expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute("download", "archive.zip");
    rerender(<AttachmentPreviewModal {...props} doc={{ ...md, id: "x", name: "bad.docx" }} />);
    await screen.findByRole("alert", {}, { timeout: 4000 });
    expect(screen.getByRole("link", { name: "Download" })).toHaveAttribute("download", "bad.docx");
  });

  it("opens the system default, an opaque selected application, the chooser and the folder", async () => {
    const openAsset = vi.fn().mockResolvedValue({});
    const bridge = {
      isDesktop: true,
      openAsset,
      assetApplications: vi.fn().mockResolvedValue([
        { id: "a".repeat(64), name: "Reader", preferred: true },
        { id: "b".repeat(64), name: "Writer", preferred: false },
      ]),
    } as unknown as HostBridge;
    render(<AttachmentPreviewModal {...props} doc={md} bridge={bridge} />);
    fireEvent.click(await screen.findByRole("button", { name: "Open with Reader" }));
    expect(openAsset).toHaveBeenLastCalledWith(
      expect.objectContaining({ mode: "default", fileName: md.name }),
    );
    for (const [name, mode] of [
      ["Writer", "application"],
      ["Choose another application…", "open_with"],
      ["Reveal in Folder", "reveal"],
    ]) {
      const button = screen.getByRole("button", { name: "Open With..." });
      await waitFor(() => expect(button).toBeEnabled());
      fireEvent.keyDown(button, { key: "Enter" });
      fireEvent.click(await screen.findByRole("menuitem", { name }));
      expect(openAsset).toHaveBeenLastCalledWith(
        expect.objectContaining({ mode, applicationId: mode === "application" ? "b".repeat(64) : undefined }),
      );
      await waitFor(() => expect(button).toBeEnabled());
    }
  });

  it("does not enumerate local handlers for web sessions or executable attachments", () => {
    const assetApplications = vi.fn();
    const bridge = { isDesktop: false, assetApplications, openAsset: vi.fn() } as unknown as HostBridge;
    render(<AssetActions fileName="memo.md" bytes={bytes} locale="en-US" bridge={bridge} />);
    render(
      <AssetActions
        fileName="setup.exe"
        bytes={bytes}
        locale="en-US"
        bridge={{ ...bridge, isDesktop: true }}
      />,
    );
    expect(screen.queryByTestId("asset-external-actions")).toBeNull();
    expect(assetApplications).not.toHaveBeenCalled();
  });
});
