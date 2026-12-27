import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AttachmentPreviewModal } from "../features/preview/AttachmentPreviewModal";
import { parseRichFenceTitle, RichMarkdown } from "../features/preview/RichMarkdown";
import { HtmlPreviewBlock, resolveHtmlPreviewTitle } from "../features/rich/HtmlPreviewBlock";
import type { WorkspaceApi } from "../lib/api-client";
import type { HostBridge } from "../lib/host-bridge";

describe("Spec 016 Task 4.2 — HtmlPreviewBlock, external link confirmation, fullscreen & Library save", () => {
  it("validates postMessage source, sends bs-html on bs-ready, clamps height, and gates external links behind host confirmation", async () => {
    const openExternalUrl = vi.fn().mockResolvedValue(undefined);
    const saveHtmlToLibrary = vi.fn().mockResolvedValue({ sha256: "a".repeat(64), fileName: "preview.html" });
    const onOpenFullscreen = vi.fn();

    const api = {
      getBaseUrl: () => "http://10.255.0.45:8787",
      saveHtmlToLibrary,
    } as unknown as WorkspaceApi;
    const bridge = {
      isDesktop: false,
      openExternalUrl,
    } as unknown as HostBridge;

    const sampleHtml = "<div><h1>Dashboard</h1><script>console.log(1)</script></div>";
    render(
      <HtmlPreviewBlock
        html={sampleHtml}
        locale="zh-CN"
        api={api}
        bridge={bridge}
        onOpenFullscreen={onOpenFullscreen}
      />,
    );

    // Toolbar omits visible "HTML 预览" text and leaves title blank when none was generated
    expect(screen.queryByText("HTML 预览")).toBeNull();
    expect(screen.queryByTestId("html-preview-title")).toBeNull();
    expect(screen.queryByText("放大预览")).toBeNull();
    expect(screen.queryByText("保存到资料空间")).toBeNull();
    expect(screen.queryByText("查看源码")).toBeNull();

    const iframe = screen.getByTestId("html-preview-iframe") as HTMLIFrameElement;
    expect(iframe.getAttribute("src")).toBe("http://10.255.0.45:8787/api/v0/html-shell");
    expect(iframe.getAttribute("sandbox")).toBe("allow-scripts");
    expect(iframe).toHaveAttribute("data-ready", "false");
    expect(screen.getByTestId("html-preview-loading")).toBeInTheDocument();

    const postMessageSpy = vi.fn();
    Object.defineProperty(iframe, "contentWindow", {
      value: { postMessage: postMessageSpy },
      configurable: true,
    });

    // Spoofed message from another source MUST be ignored
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "bs-link", url: "https://spoofed.example.com" },
        source: window,
      }),
    );
    expect(screen.queryByTestId("html-external-link-bar")).toBeNull();
    expect(openExternalUrl).not.toHaveBeenCalled();

    // Real bs-ready from shell iframe triggers bs-html payload
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "bs-ready" },
        source: iframe.contentWindow,
      }),
    );
    expect(postMessageSpy).toHaveBeenCalledWith(
      expect.objectContaining({ type: "bs-html", html: sampleHtml }),
      "*",
    );
    await waitFor(() => {
      expect(screen.queryByTestId("html-preview-loading")).toBeNull();
      expect(iframe).toHaveAttribute("data-ready", "true");
    });

    // Real bs-height > 480 reveals icon-only expand button and clamps at 4000px
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "bs-height", height: 9000 },
        source: iframe.contentWindow,
      }),
    );
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "展开" })).toBeInTheDocument();
    });
    expect(screen.queryByText("展开")).toBeNull();

    // Real bs-link with non-http scheme is ignored
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "bs-link", url: "javascript:alert(1)" },
        source: iframe.contentWindow,
      }),
    );
    expect(screen.queryByTestId("html-external-link-bar")).toBeNull();

    // Real bs-link with https shows confirmation bar WITHOUT auto-opening
    window.dispatchEvent(
      new MessageEvent("message", {
        data: { type: "bs-link", url: "https://docs.botseat.dev/guide" },
        source: iframe.contentWindow,
      }),
    );
    await waitFor(() => {
      expect(screen.getByTestId("html-external-link-bar")).toBeInTheDocument();
    });
    expect(openExternalUrl).not.toHaveBeenCalled();

    // Explicit click opens URL
    fireEvent.click(screen.getByTestId("html-external-link-confirm"));
    expect(openExternalUrl).toHaveBeenCalledWith("https://docs.botseat.dev/guide");
    expect(screen.queryByTestId("html-external-link-bar")).toBeNull();

    // Save to Library uploads raw HTML
    fireEvent.click(screen.getByTestId("html-save-to-library-btn"));
    await waitFor(() => {
      expect(saveHtmlToLibrary).toHaveBeenCalledWith(expect.stringMatching(/\.html$/), sampleHtml);
    });

    // Fullscreen icon button passes htmlSource target
    fireEvent.click(screen.getByRole("button", { name: "放大预览" }));
    expect(onOpenFullscreen).toHaveBeenCalledWith(
      expect.objectContaining({ mimeType: "text/html", htmlSource: sampleHtml }),
    );

    // Toggle source view and verify copy icon button appears in the toolbar
    fireEvent.click(screen.getByTestId("html-toggle-source-btn"));
    expect(screen.getByTestId("html-source-view")).toBeInTheDocument();
    expect(screen.getByTestId("html-copy-source-btn")).toBeInTheDocument();
  });

  it("never executes ordinary ```html blocks or html-preview when richBlocks=false", async () => {
    const normalHtml = "```html\n<script>alert(1)</script>\n```";
    render(<RichMarkdown content={normalHtml} locale="zh-CN" appearance="light" richBlocks />);
    expect(screen.queryByTestId("rich-html-preview-block")).toBeNull();
    expect(screen.getByTestId("rich-shiki-block")).toBeInTheDocument();

    const previewInUserMsg = "```html-preview\n<div>hi</div>\n```";
    render(
      <RichMarkdown content={previewInUserMsg} locale="zh-CN" appearance="light" richBlocks={false} />,
    );
    expect(screen.queryByTestId("rich-html-preview-block")).toBeNull();
  });

  it("shows dynamic loading skeleton instead of raw HTML code while html-preview is streaming", () => {
    const streamingHtml =
      "正在生成图表：\n```html-preview\n<!DOCTYPE html><html><body><div id=\"kline\">chart</div>";
    render(
      <RichMarkdown
        content={streamingHtml}
        locale="zh-CN"
        appearance="light"
        richBlocks
        streaming
      />,
    );
    const skeleton = screen.getByTestId("rich-block-skeleton");
    expect(skeleton).toHaveAttribute("data-block-kind", "html-preview");
    expect(skeleton).toHaveAttribute("aria-busy", "true");
    expect(screen.getByText("正在生成页面…")).toBeInTheDocument();
    expect(screen.queryByTestId("rich-shiki-block")).toBeNull();
    expect(screen.queryByText(/<!DOCTYPE html>/)).toBeNull();
  });

  it("displays block title from html-preview fence or HTML <title>, and leaves blank when absent or generic", async () => {
    expect(parseRichFenceTitle('html-preview title="上证指数 K 线"')).toBe("上证指数 K 线");
    expect(parseRichFenceTitle("html-preview title='营收趋势图'")).toBe("营收趋势图");
    expect(parseRichFenceTitle("html-preview 季度营收看板")).toBe("季度营收看板");
    expect(parseRichFenceTitle("html-preview")).toBeUndefined();

    expect(resolveHtmlPreviewTitle(undefined, "<html><head><title>Document</title></head></html>")).toBe("");
    expect(resolveHtmlPreviewTitle(undefined, "<html><head><title>HTML 预览</title></head></html>")).toBe("");
    expect(resolveHtmlPreviewTitle(undefined, "<html><head><title>基金净值走势</title></head></html>")).toBe(
      "基金净值走势",
    );

    const streamingWithTitle =
      '```html-preview title="上证指数 · 近 60 个交易日 K 线"\n<!DOCTYPE html><div>chart</div>';
    const { rerender } = render(
      <RichMarkdown
        content={streamingWithTitle}
        locale="zh-CN"
        appearance="light"
        richBlocks
        streaming
      />,
    );
    expect(screen.getByTestId("rich-block-skeleton")).toHaveAttribute(
      "data-block-kind",
      "html-preview",
    );
    expect(screen.getByText("上证指数 · 近 60 个交易日 K 线")).toBeInTheDocument();

    const closedWithTitle =
      '```html-preview title="上证指数 · 近 60 个交易日 K 线"\n<div>chart</div>\n```';
    rerender(
      <RichMarkdown content={closedWithTitle} locale="zh-CN" appearance="light" richBlocks />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("html-preview-title")).toHaveTextContent(
        "上证指数 · 近 60 个交易日 K 线",
      );
    });

    const closedWithoutTitle = "```html-preview\n<html><head><title>Document</title></head><body>ok</body></html>\n```";
    rerender(
      <RichMarkdown content={closedWithoutTitle} locale="zh-CN" appearance="light" richBlocks />,
    );
    await waitFor(() => {
      expect(screen.getByTestId("rich-html-preview-block")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("html-preview-title")).toBeNull();
  });

  it("renders AttachmentPreviewModal htmlSource via the same isolated preview shell without downloading assets", async () => {
    const downloadAsset = vi.fn();
    const api = {
      getBaseUrl: () => "http://127.0.0.1:8787",
      downloadAsset,
    } as unknown as WorkspaceApi;

    render(
      <AttachmentPreviewModal
        open
        onOpenChange={() => {}}
        locale="zh-CN"
        appearance="light"
        api={api}
        doc={{
          id: "html-1",
          name: "preview.html",
          mimeType: "text/html",
          htmlSource: "<p>Fullscreen preview</p>",
        }}
      />,
    );

    await waitFor(() => {
      expect(screen.getByTestId("preview-html-shell-view")).toBeInTheDocument();
      expect(screen.getByTestId("html-preview-iframe")).toBeInTheDocument();
    });
    expect(downloadAsset).not.toHaveBeenCalled();
  });
});
