import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView } from "../features/chat/ChatView";
import {
  AttachmentPreviewModal,
  PDF_WORKER_SRC,
  sanitizeDocxHtml,
} from "../features/preview/AttachmentPreviewModal";
import { RichMarkdown } from "../features/preview/RichMarkdown";
import { BotSeatApiError, HttpWorkspaceApi } from "../lib/api-client";
import {
  classifyAttachmentKind,
  MAX_ATTACHMENTS_PER_MESSAGE,
  MAX_FILE_OR_IMAGE_BYTES,
  MAX_VIDEO_BYTES,
  validateAttachmentBatch,
} from "../lib/attachments";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
import type { DurableSendJournal } from "../lib/types";
import { DurableSendScheduler } from "../stores/durable-send";

const ALL_FEATURE_SOURCES = import.meta.glob<string>("../features/**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

function createPersistentTestBridge(): {
  bridge: HostBridge;
  journals: Map<string, DurableSendJournal>;
  staged: Map<string, Uint8Array>;
  pruneSpy: ReturnType<typeof vi.fn>;
} {
  const journals = new Map<string, DurableSendJournal>();
  const staged = new Map<string, Uint8Array>();
  const keyOf = (scope: string, id: string) => `${scope}::${id}`;

  const pruneSpy = vi.fn(async (scope: string, keepIds: string[]) => {
    const keep = new Set(keepIds);
    const prefix = `${scope}::`;
    let removed = 0;
    for (const fullKey of Array.from(staged.keys())) {
      if (!fullKey.startsWith(prefix)) continue;
      const id = fullKey.slice(prefix.length);
      if (!keep.has(id)) {
        staged.delete(fullKey);
        removed += 1;
      }
    }
    return removed;
  });

  const bridge: HostBridge = {
    isDesktop: true,
    isHostedWeb: false,
    async readAuthToken() {
      return null;
    },
    async writeAuthToken() {},
    async clearAuthToken() {},
    readLastProfile: () => null,
    writeLastProfile: () => {},
    async readPrefs() {
      return DEFAULT_HOST_PREFS;
    },
    async writePrefs(patch) {
      return { ...DEFAULT_HOST_PREFS, ...patch };
    },
    async getGlassCapabilities() {
      return {
        backend: "liquid-glass",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: false,
        supportsLiquidGlass: true,
      };
    },
    async setNativeGlassEnabled(enabled) {
      return {
        backend: enabled ? "liquid-glass" : "css-fallback",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: !enabled,
        supportsLiquidGlass: true,
      };
    },
    async setNativeTheme() {},
    applyGlassCapabilities() {},
    subscribeCrossTabSignOut: () => () => {},
    async getShortcuts() {
      return { bindings: {}, screenbotShortcut: "DoubleCommand", recording: false };
    },
    async setShortcut() {
      return { bindings: {}, screenbotShortcut: "DoubleCommand", recording: false };
    },
    async setShortcutRecording(recording) {
      return { bindings: {}, screenbotShortcut: "DoubleCommand", recording };
    },
    async showNotification() {
      return { shown: true, suppressedReason: null };
    },
    subscribeNotificationClick: () => () => {},
    async durableSendRead(scope) {
      const saved = journals.get(scope);
      return saved ? structuredClone(saved) : null;
    },
    async durableSendWrite(scope, journal) {
      journals.set(scope, structuredClone(journal));
      return journals.size;
    },
    async durableSendStageFile(scope, stagingId, bytes) {
      staged.set(keyOf(scope, stagingId), new Uint8Array(bytes));
      return { stagingId, byteSize: bytes.byteLength, sha256: "sha256-stub" };
    },
    async durableSendReadStaged(scope, stagingId) {
      const found = staged.get(keyOf(scope, stagingId));
      if (!found) throw new Error(`Missing staged file ${stagingId}`);
      return new Uint8Array(found);
    },
    async durableSendDiscardStaged(scope, stagingId) {
      staged.delete(keyOf(scope, stagingId));
    },
    durableSendPruneOrphans: pruneSpy,
  };

  return { bridge, journals, staged, pruneSpy };
}

describe("Spec 012 Phase 3 — Lazy Rich-Media Preview & Durable Send Queue (FP-085)", () => {
  it("enforces attachment limits and classifies .ts (video/mp2t), .txt/.diff, and audio/webm accurately", () => {
    expect(classifyAttachmentKind("index.ts", "video/mp2t")).toBe("code");
    expect(classifyAttachmentKind("patch.diff", "text/plain")).toBe("code");
    expect(classifyAttachmentKind("notes.txt", "")).toBe("code");
    expect(classifyAttachmentKind("memo.webm", "audio/webm")).toBe("audio");

    const tooMany = Array.from({ length: MAX_ATTACHMENTS_PER_MESSAGE + 1 }, (_, i) => ({
      name: `file-${i}.png`,
      size: 1024,
      type: "image/png",
    }));
    expect(validateAttachmentBatch(0, tooMany).errors[0]?.code).toBe("TOO_MANY_ATTACHMENTS");

    // A .ts code file reported as video/mp2t by browsers MUST use the 25 MiB cap, NOT 200 MiB
    const oversizedTs = [
      { name: "huge.ts", size: MAX_FILE_OR_IMAGE_BYTES + 1, type: "video/mp2t" },
    ];
    expect(validateAttachmentBatch(0, oversizedTs).errors[0]?.code).toBe("FILE_TOO_LARGE");

    const validVideo = [{ name: "demo.mp4", size: 150 * 1024 * 1024, type: "video/mp4" }];
    expect(validateAttachmentBatch(0, validVideo).ok).toBe(true);

    const oversizedVideo = [
      { name: "raw.mp4", size: MAX_VIDEO_BYTES + 1, type: "video/mp4" },
    ];
    expect(validateAttachmentBatch(0, oversizedVideo).errors[0]?.code).toBe("VIDEO_TOO_LARGE");
  });

  it("renders RichMarkdown with inline + block KaTeX, Mermaid zoom, and Shiki code blocks", async () => {
    const sample = [
      "### Architecture Formula",
      "",
      "- **Area**: $S=\\pi r^2$ and paren \\(x + y\\) stay formatted inside list.",
      "",
      "Price is $100/mo and $200 total.",
      "",
      "$$E = mc^2$$",
      "",
      "```mermaid",
      "graph TD; A-->B;",
      "```",
      "",
      "```ts",
      "export const ready: boolean = true;",
      "```",
    ].join("\n");

    const { container } = render(<RichMarkdown content={sample} locale="en-US" appearance="light" />);

    // P1-A regression: list item + bold formatting preserved alongside inline KaTeX, currency untouched
    expect(container.querySelector("li strong")?.textContent).toBe("Area");
    expect(screen.getAllByTestId("rich-katex-inline")).toHaveLength(2);
    expect(screen.getByText(/Price is \$100\/mo and \$200 total\./)).toBeInTheDocument();
    expect(screen.getByTestId("rich-katex-block")).toBeInTheDocument();
    expect(screen.getByTestId("rich-mermaid-block")).toBeInTheDocument();
    expect(screen.getByTestId("rich-shiki-block")).toBeInTheDocument();

    // Verify both inline and block KaTeX hydrate asynchronously
    await waitFor(() => {
      expect(screen.getByTestId("rich-katex-block").querySelector(".katex")).not.toBeNull();
      expect(screen.getAllByTestId("rich-katex-inline")[0].querySelector(".katex")).not.toBeNull();
    });

    // Verify Mermaid zoom control updates zoom label
    fireEvent.click(screen.getByRole("button", { name: "Zoom in" }));
    expect(screen.getByText(/125%/)).toBeInTheDocument();
  });

  it("configures local pdf.worker asset URL, keeps PDF canvas mounted, sanitizes DOCX HTML, and fetches remote assets with auth", async () => {
    expect(PDF_WORKER_SRC).toMatch(/pdf\.worker/);

    // Verify strict DOCX HTML whitelist sanitizer preserves structure and strips XSS
    const cleaned = sanitizeDocxHtml(
      `<h1>Contract</h1><table><tr><th>Clause</th></tr><tr><td>Safe</td></tr></table><script>alert(1)</script><a href="javascript:alert(2)">Bad</a><a href="https://botseat.dev">Docs</a>`,
    );
    expect(cleaned).toContain("<h1>Contract</h1>");
    expect(cleaned).toContain("<table>");
    expect(cleaned).not.toContain("<script");
    expect(cleaned).not.toContain("javascript:");
    expect(cleaned).toContain('href="https://botseat.dev"');

    const demoApi = new DemoWorkspaceApi("enterprise");
    const downloadSpy = vi.spyOn(demoApi, "downloadAsset");
    const onFollowUp = vi.fn();

    // 1. Remote Library CSV fetched via `api.downloadAsset` (no hardcoded fake fallback in view)
    const { rerender } = render(
      <TooltipProvider>
        <AttachmentPreviewModal
          open
          onOpenChange={() => {}}
          locale="en-US"
          appearance="light"
          api={demoApi}
          onFollowUp={onFollowUp}
          doc={{
            id: "lib-2",
            assetSha256: "lib-2",
            name: "budget.csv",
            mimeType: "text/csv",
          }}
        />
      </TooltipProvider>,
    );

    await screen.findByTestId("preview-spreadsheet-view");
    expect(downloadSpy).toHaveBeenCalledWith("lib-2");
    const cell = await screen.findByText("186400");
    const writeText = vi.fn().mockResolvedValue(undefined);
    const previous = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    try {
      fireEvent.click(cell);
      expect(writeText).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: "Copy selection" }));
      await screen.findByText(/Cell copied: 186400/);
      expect(writeText).toHaveBeenCalledWith("186400");
    } finally {
      if (previous) Object.defineProperty(navigator, "clipboard", previous);
      else Reflect.deleteProperty(navigator, "clipboard");
    }

    // Preview-side follow-up composer
    fireEvent.change(screen.getByPlaceholderText(/Ask the Bot a follow-up/), {
      target: { value: "Summarize budget variance" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Ask Bot" }));
    expect(onFollowUp).toHaveBeenCalledWith(
      expect.objectContaining({ id: "lib-2", name: "budget.csv" }),
      "Summarize budget variance",
    );

    // 2. PDF view keeps `<canvas>` mounted in DOM
    rerender(
      <TooltipProvider>
        <AttachmentPreviewModal
          open
          onOpenChange={() => {}}
          locale="en-US"
          appearance="light"
          doc={{
            id: "doc-pdf",
            name: "acceptance.pdf",
            mimeType: "application/pdf",
            textContent: "Q4 Acceptance Report Summary",
          }}
        />
      </TooltipProvider>,
    );
    await screen.findByTestId("preview-pdf-view");
    expect(screen.getByTestId("preview-pdf-canvas")).toBeInTheDocument();
    expect(screen.getByText(/Page 1 \/ 1/)).toBeInTheDocument();

    // 3. Image zoom & rotation
    rerender(
      <TooltipProvider>
        <AttachmentPreviewModal
          open
          onOpenChange={() => {}}
          locale="en-US"
          appearance="light"
          doc={{
            id: "doc-img",
            name: "diagram.png",
            mimeType: "image/png",
            url: "data:image/png;base64,iVBORw0KGgo=",
          }}
        />
      </TooltipProvider>,
    );
    await screen.findByTestId("preview-image-view");
    fireEvent.click(screen.getByRole("button", { name: "Rotate 90°" }));
    expect(screen.getByRole("img", { name: "diagram.png" }).getAttribute("style")).toContain(
      "rotate(90deg)",
    );

    // 4. Audio & Video playback surfaces
    rerender(
      <TooltipProvider>
        <AttachmentPreviewModal
          open
          onOpenChange={() => {}}
          locale="en-US"
          appearance="light"
          doc={{
            id: "doc-audio",
            name: "memo.webm",
            mimeType: "audio/webm",
            url: "blob:audio",
          }}
        />
      </TooltipProvider>,
    );
    await screen.findByTestId("preview-audio-view");

    rerender(
      <TooltipProvider>
        <AttachmentPreviewModal
          open
          onOpenChange={() => {}}
          locale="en-US"
          appearance="light"
          doc={{
            id: "doc-video",
            name: "walkthrough.mp4",
            mimeType: "video/mp4",
            url: "blob:video",
          }}
        />
      </TooltipProvider>,
    );
    await screen.findByTestId("preview-video-view");
  });

  it("matches Spec 004/005 HTTP wire contracts: raw binary upload with x-file-name + clientId message + 202 unwrap", async () => {
    const calls: Array<{ url: string; init?: RequestInit }> = [];
    const mockFetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      calls.push({ url, init });
      if (url.endsWith("/api/v0/assets")) {
        return new Response(
          JSON.stringify({
            sha256: "a".repeat(64),
            byteSize: 4,
            mimeType: "image/png",
            fileName: "report.png",
            refCount: 1,
          }),
          { status: 201, headers: { "Content-Type": "application/json" } },
        );
      }
      if (url.endsWith("/api/v0/channels/chan-1/messages")) {
        // Real Rust backend serializes ChannelMessage in snake_case + metadata.attachments
        return new Response(
          JSON.stringify({
            duplicate: false,
            message: {
              id: "msg-99",
              channel_id: "chan-1",
              sender_kind: "user",
              sender_id: "Alice",
              client_id: "cid-123",
              content: "Hello",
              created_at: "2026-12-22T00:00:00Z",
              metadata: {
                attachments: [
                  { sha256: "a".repeat(64), fileName: "report.png", mimeType: "image/png", byteSize: 4 },
                ],
              },
            },
          }),
          { status: 202, headers: { "Content-Type": "application/json" } },
        );
      }
      return new Response(new Uint8Array([10, 20, 30]), { status: 200 });
    });

    const httpApi = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => "tok-live",
      fetchImpl: mockFetch as unknown as typeof fetch,
    });

    const uploaded = await httpApi.uploadAsset("report.png", "image/png", new Uint8Array([1, 2, 3, 4]));
    expect(uploaded.sha256).toBe("a".repeat(64));
    const uploadHeaders = calls[0].init?.headers as Record<string, string>;
    expect(uploadHeaders["Content-Type"]).toBe("image/png");
    expect(uploadHeaders["x-file-name"]).toBe("report.png");
    expect(uploadHeaders.Authorization).toBe("Bearer tok-live");
    expect(calls[0].init?.body).toBeInstanceOf(Uint8Array);

    const delivered = await httpApi.sendChannelMessage("chan-1", "Hello", "msg-1", {
      clientId: "cid-123",
      attachments: [
        { sha256: uploaded.sha256, fileName: "report.png", mimeType: "image/png", byteSize: 4 },
      ],
    });
    expect(delivered.id).toBe("msg-99");
    expect(delivered.channelId).toBe("chan-1");
    expect(delivered.nonce).toBe("cid-123");
    expect(delivered.attachments?.[0]?.sha256).toBe("a".repeat(64));
    expect(delivered.attachments?.[0]?.name).toBe("report.png");
    const sentBody = JSON.parse(String(calls[1].init?.body));
    expect(sentBody.clientId).toBe("cid-123");
    expect(sentBody.metadata.clientPlatform).toBe("web");
    expect(sentBody.metadata.replyToMessageId).toBe("msg-1");
    expect(sentBody.metadata.attachments[0].sha256).toBe("a".repeat(64));

    const downloaded = await httpApi.downloadAsset(uploaded.sha256);
    expect(Array.from(downloaded)).toEqual([10, 20, 30]);
    expect(calls[2].url).toBe(`http://127.0.0.1:8787/api/v0/assets/${uploaded.sha256}`);
  });

  it("keeps the quoted message on a sent message after the server round-trip", async () => {
    const bodies: Array<Record<string, unknown>> = [];
    const mockFetch = vi.fn(async (_url: string, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body)) as Record<string, unknown>;
      bodies.push(body);
      const metadata = body.metadata as Record<string, unknown>;
      return new Response(
        JSON.stringify({
          message: {
            id: "msg-100",
            channel_id: "chan-1",
            sender_kind: "user",
            sender_id: "Alice",
            client_id: body.clientId,
            content: body.content,
            created_at: "2026-12-23T00:00:00Z",
            metadata,
          },
        }),
        { status: 202, headers: { "Content-Type": "application/json" } },
      );
    });
    const httpApi = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => "tok-live",
      fetchImpl: mockFetch as unknown as typeof fetch,
    });

    const withSnapshot = await httpApi.sendChannelMessage("chan-1", "分析文件内容", "msg-7", {
      clientId: "cid-1",
      replyPreview: { senderName: "雪兔", excerpt: "grok-bots-analysis.md" },
    });
    expect((bodies[0].metadata as Record<string, unknown>).replyPreview).toEqual({
      senderName: "雪兔",
      excerpt: "grok-bots-analysis.md",
    });
    expect(withSnapshot.replyTo).toEqual({
      id: "msg-7",
      senderName: "雪兔",
      excerpt: "grok-bots-analysis.md",
    });

    // Messages sent before the snapshot existed still expose the quoted id for transcript lookup.
    const legacy = await httpApi.sendChannelMessage("chan-1", "旧消息", "msg-8", { clientId: "cid-2" });
    expect(legacy.replyTo).toEqual({ id: "msg-8", senderName: "", excerpt: "" });

    const plain = await httpApi.sendChannelMessage("chan-1", "无引用", null, { clientId: "cid-3" });
    expect(plain.replyTo).toBeNull();
  });

  it("enforces strict per-channel FIFO ordering, stops retrying permanent 4xx errors, and skips pruning on read failure", async () => {
    const { bridge, staged, pruneSpy } = createPersistentTestBridge();
    const api = new DemoWorkspaceApi("enterprise");
    const scopeA = "scope-a";
    const scopeB = "scope-b";

    // Seed another account's staged file to prove scope isolation
    await bridge.durableSendStageFile(scopeB, "keep-b", new Uint8Array([7, 7]));

    // 1. Journal read failure must NEVER trigger orphan pruning
    const readSpy = vi.spyOn(bridge, "durableSendRead").mockRejectedValueOnce(new Error("IO glitch"));
    const guardScheduler = new DurableSendScheduler({ scope: scopeA, api, bridge });
    await guardScheduler.restoreAndFlush();
    expect(pruneSpy).not.toHaveBeenCalled();
    readSpy.mockRestore();
    guardScheduler.dispose();

    // 2. Strict per-channel FIFO: if msg1 fails transiently, msg2 in same channel MUST wait
    const sentOrder: string[] = [];
    let failFirst = true;
    const realSend = api.sendChannelMessage.bind(api);
    vi.spyOn(api, "sendChannelMessage").mockImplementation(async (ch, content, replyTo, opts) => {
      if (content === "first" && failFirst) {
        throw new Error("503 temporary outage");
      }
      if (content === "expired-auth") {
        throw new BotSeatApiError({
          status: 401,
          code: "unauthorized",
          message: "Session expired",
        });
      }
      if (content === "bad-request") {
        throw new BotSeatApiError({
          status: 400,
          code: "BAD_REQUEST",
          message: "Empty or rejected payload",
        });
      }
      sentOrder.push(content);
      return realSend(ch, content, replyTo, opts);
    });

    const fifoScheduler = new DurableSendScheduler({
      scope: scopeA,
      api,
      bridge,
      baseBackoffMs: 60_000,
    });
    await fifoScheduler.enqueue({ channelId: "chan-atlas", content: "first" });
    await fifoScheduler.enqueue({ channelId: "chan-atlas", content: "second" });
    await fifoScheduler.flush();
    // Neither should have leapfrogged
    expect(sentOrder).toEqual([]);

    failFirst = false;
    await fifoScheduler.retryNow();
    expect(sentOrder).toEqual(["first", "second"]);

    // 3. 401 expired session stays retryable (`failed`), while 400 marks `permanent_error`
    await fifoScheduler.enqueue({ channelId: "chan-auth", content: "expired-auth" });
    await fifoScheduler.flush();
    expect(fifoScheduler.getItems().find((i) => i.channelId === "chan-auth")?.status).toBe(
      "failed",
    );

    await fifoScheduler.enqueue({ channelId: "chan-atlas", content: "bad-request" });
    await fifoScheduler.flush();
    const badEntry = fifoScheduler.getItems().find((i) => i.channelId === "chan-atlas");
    expect(badEntry?.status).toBe("permanent_error");

    // Account B's staged file must remain completely untouched
    expect(staged.has(`${scopeB}::keep-b`)).toBe(true);
    fifoScheduler.dispose();
  });

  it("survives offline send + simulated crash restart, delivers once via idempotent clientId, and cleans staging/orphans", async () => {
    const { bridge, journals, staged } = createPersistentTestBridge();
    const api = new DemoWorkspaceApi("enterprise");
    const scope = "enterprise|https://hub.xinghe.demo|ent-1|u1";

    // Seed an orphan staging file under this scope to verify startup pruning
    staged.set(`${scope}::550e8400-e29b-41d4-a716-446655449999`, new Uint8Array([9, 9, 9]));

    let offline = true;
    const realSend = api.sendChannelMessage.bind(api);
    vi.spyOn(api, "sendChannelMessage").mockImplementation(async (channelId, content, replyToId, options) => {
      if (offline) {
        throw new Error("Network offline");
      }
      return realSend(channelId, content, replyToId, options);
    });

    const scheduler1 = new DurableSendScheduler({
      scope,
      api,
      bridge,
      baseBackoffMs: 60_000,
    });

    const payloadBytes = new Uint8Array([1, 2, 3, 4, 5]);
    const entry = await scheduler1.enqueue({
      channelId: "chan-atlas",
      content: "Offline report with attachment",
      attachments: [{ name: "offline.png", mimeType: "image/png", bytes: payloadBytes }],
    });
    await scheduler1.flush();

    expect(journals.get(scope)?.items).toHaveLength(1);
    expect(staged.has(`${scope}::${entry.attachments[0].stagingId}`)).toBe(true);

    // Simulate hard app kill
    scheduler1.dispose();

    // Restart with network restored
    offline = false;
    const deliveredMessages: string[] = [];
    const scheduler2 = new DurableSendScheduler({
      scope,
      api,
      bridge,
      onDelivered: (msg) => deliveredMessages.push(msg.id),
    });

    await scheduler2.restoreAndFlush();

    expect(deliveredMessages).toHaveLength(1);
    expect(journals.get(scope)?.items).toHaveLength(0);
    expect(staged.size).toBe(0);

    // Verify idempotent `clientId` deduplication on replay
    const duplicateReplay = await api.sendChannelMessage(
      "chan-atlas",
      "Offline report with attachment",
      null,
      { clientId: entry.nonce },
    );
    expect(duplicateReplay.id).toBe(deliveredMessages[0]);

    const history = await api.getChannelDetail("chan-atlas");
    const matches = history.messages.filter((m) => m.nonce === entry.nonce);
    expect(matches).toHaveLength(1);
    expect(matches[0].attachments?.[0]?.name).toBe("offline.png");

    scheduler2.dispose();
  });

  it("clears the chat composer immediately on submit and shows a spinning indicator beside the in-flight bubble", async () => {
    const { bridge } = createPersistentTestBridge();
    const api = new DemoWorkspaceApi("personal");
    const realSend = api.sendChannelMessage.bind(api);

    let resolveSend: (() => void) | null = null;
    vi.spyOn(api, "sendChannelMessage").mockImplementation(
      (channelId, content, replyToId, options) =>
        new Promise((resolve, reject) => {
          resolveSend = () => {
            realSend(channelId, content, replyToId, options).then(resolve, reject);
          };
        }),
    );

    const { container } = render(
      <TooltipProvider>
        <ChatView
          api={api}
          bridge={bridge}
          authScope="personal|test"
          channelId="chan-atlas"
          channelTitle="Atlas"
          bots={[]}
          locale="en-US"
          enterprisePaused={false}
          isEnterprise={false}
        />
      </TooltipProvider>,
    );

    const textarea = (await screen.findByRole("textbox")) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: "Find an avatar for me" } });
    expect(textarea.value).toBe("Find an avatar for me");

    fireEvent.keyDown(textarea, { key: "Enter" });

    // Composer clears immediately without waiting for sendChannelMessage to resolve.
    expect(textarea.value).toBe("");

    // Optimistic bubble appears with a rotating spinner beside it while in flight.
    await waitFor(() => {
      const pendingBubble = container.querySelector("[data-pending]");
      expect(pendingBubble).toBeTruthy();
      expect(pendingBubble?.textContent).toContain("Find an avatar for me");
      expect(pendingBubble?.querySelector(".bs-delivery-sending .bs-spinner")).toBeTruthy();
    });

    // Resolve the network request; the pending spinner disappears and the delivered bubble stays.
    expect(resolveSend).not.toBeNull();
    resolveSend!();

    await waitFor(() => {
      expect(container.querySelector("[data-pending]")).toBeNull();
    });
    expect(screen.getByText("Find an avatar for me")).toBeTruthy();
  });

  it("keeps preview feature isolated with zero cross-feature imports and zero hardcoded CJK", () => {
    const domains = [
      "chat",
      "outcomes",
      "workspace",
      "settings",
      "screen-voice",
      "preview",
    ] as const;

    const stripComments = (src: string) =>
      src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    const cjkRegex = /[\u4e00-\u9fff]/;

    for (const [filePath, source] of Object.entries(ALL_FEATURE_SOURCES)) {
      expect(
        cjkRegex.test(stripComments(source)),
        `${filePath} must not contain hardcoded CJK`,
      ).toBe(false);

      const m = filePath.match(
        /^\.\.\/features\/(chat|outcomes|workspace|settings|screen-voice|preview)\//,
      );
      if (!m) continue;
      const current = m[1];
      for (const other of domains) {
        if (other === current) continue;
        const forbidden = new RegExp(`from\\s+["']\\.\\.\\/${other}(\\/|["'])`);
        expect(forbidden.test(source), `${filePath} must not import ../${other}`).toBe(false);
      }
    }
  });
});
