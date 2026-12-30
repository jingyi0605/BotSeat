import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatView, type ChatViewProps } from "../features/chat/ChatView";
import {
  resetChatDraftMemoryForTests,
  resolveChatDraftKey,
  resolveTaskDraftKey,
} from "../lib/chat-drafts";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { hostBridge, type HostBridge } from "../lib/host-bridge";
import type { BotSummary, ChatMessage } from "../lib/types";

function installMemoryLocalStorage() {
  const backing = new Map<string, string>();
  const storage: Storage = {
    get length() {
      return backing.size;
    },
    clear() {
      backing.clear();
    },
    getItem(key: string) {
      return backing.has(key) ? backing.get(key)! : null;
    },
    key(index: number) {
      return Array.from(backing.keys())[index] ?? null;
    },
    removeItem(key: string) {
      backing.delete(key);
    },
    setItem(key: string, value: string) {
      backing.set(key, String(value));
    },
  };
  Object.defineProperty(window, "localStorage", { value: storage, configurable: true });
  Object.defineProperty(globalThis, "localStorage", { value: storage, configurable: true });
  return backing;
}

const BOTS: BotSummary[] = [
  {
    id: "bot-atlas",
    dmChannelId: "chan-atlas",
    name: "Atlas",
    title: "Research",
    description: "Research bot",
    isPrimary: true,
    status: "active",
    spaceType: "personal",
    enterpriseLifecycle: "active",
    ownershipEpoch: 1,
    notifyLevel: "every_message",
    updatedAt: "2026-12-26T00:00:00Z",
  },
  {
    id: "bot-nova",
    dmChannelId: "chan-nova",
    name: "Nova",
    title: "Operations",
    description: "Ops bot",
    isPrimary: false,
    status: "active",
    spaceType: "personal",
    enterpriseLifecycle: "active",
    ownershipEpoch: 1,
    notifyLevel: "every_message",
    updatedAt: "2026-12-26T00:00:00Z",
  },
];

function renderChat(overrides: Partial<ChatViewProps> = {}) {
  const api = overrides.api ?? new DemoWorkspaceApi("personal");
  const props: ChatViewProps = {
    api,
    authScope: "personal|http://127.0.0.1:8787|personal|u1",
    channelId: "chan-atlas",
    channelTitle: "Atlas",
    channelKind: "bot_dm",
    defaultBotId: "bot-atlas",
    bots: BOTS,
    locale: "en-US",
    enterprisePaused: false,
    isEnterprise: false,
    ...overrides,
  };
  const view = render(
    <TooltipProvider>
      <ChatView {...props} />
    </TooltipProvider>,
  );
  return {
    api,
    view,
    rerenderWith(next: Partial<ChatViewProps>) {
      view.rerender(
        <TooltipProvider>
          <ChatView {...props} {...next} />
        </TooltipProvider>,
      );
    },
  };
}

describe("Chat draft isolation and persistence (PC & Web)", () => {
  beforeEach(() => {
    installMemoryLocalStorage();
    resetChatDraftMemoryForTests({ clearStorage: true });
  });

  afterEach(() => {
    resetChatDraftMemoryForTests({ clearStorage: true });
  });

  it("derives bot-isolated keys for primary DMs, channel keys for temporary sessions & groups, and task keys for targeted steering", () => {
    expect(
      resolveChatDraftKey({ channelId: "chan-atlas", channelKind: "bot_dm", defaultBotId: "bot-atlas" }),
    ).toBe("bot:bot-atlas");
    expect(
      resolveChatDraftKey({ channelId: "bot-atlas", channelKind: "bot_dm", defaultBotId: "bot-atlas" }),
    ).toBe("bot:bot-atlas");
    expect(
      resolveChatDraftKey({ channelId: "side-pricing", channelKind: "bot_side_chat", defaultBotId: "bot-atlas" }),
    ).toBe("channel:side-pricing");
    expect(
      resolveChatDraftKey({ channelId: "chan-warroom", channelKind: "group", defaultBotId: "bot-atlas" }),
    ).toBe("channel:chan-warroom");
    expect(resolveChatDraftKey({ channelId: null, channelKind: null, defaultBotId: null })).toBeNull();
    expect(resolveTaskDraftKey("task-123")).toBe("task:task-123");
    expect(resolveTaskDraftKey("  ")).toBeNull();
  });

  it("isolates primary DM and temporary session drafts for the same bot without overwriting either", () => {
    const { rerenderWith } = renderChat();

    const input = () => screen.getByRole("textbox");
    fireEvent.change(input(), { target: { value: "Primary DM supplier email draft" } });
    expect(input()).toHaveValue("Primary DM supplier email draft");

    // Switch into a temporary session belonging to the SAME bot (bot-atlas).
    rerenderWith({
      channelId: "side-pricing-1",
      channelTitle: "供应商报价",
      channelKind: "bot_side_chat",
      defaultBotId: "bot-atlas",
    });
    expect(input()).toHaveValue("");
    fireEvent.change(input(), { target: { value: "Temporary session draft" } });
    expect(input()).toHaveValue("Temporary session draft");

    // Return to primary DM: original draft is 100% intact.
    rerenderWith({
      channelId: "chan-atlas",
      channelTitle: "Atlas",
      channelKind: "bot_dm",
      defaultBotId: "bot-atlas",
    });
    expect(input()).toHaveValue("Primary DM supplier email draft");

    // Return to temporary session: its draft is also preserved.
    rerenderWith({
      channelId: "side-pricing-1",
      channelTitle: "供应商报价",
      channelKind: "bot_side_chat",
      defaultBotId: "bot-atlas",
    });
    expect(input()).toHaveValue("Temporary session draft");
  });

  it("isolates drafts per bot and group when switching conversations without leaking or overwriting", () => {
    const { rerenderWith } = renderChat();

    const input = () => screen.getByRole("textbox");
    fireEvent.change(input(), { target: { value: "Atlas draft content" } });
    expect(input()).toHaveValue("Atlas draft content");

    // Switch to Bot Nova: composer is clean and does not inherit Atlas's draft.
    rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      channelKind: "bot_dm",
      defaultBotId: "bot-nova",
    });
    expect(input()).toHaveValue("");
    fireEvent.change(input(), { target: { value: "Nova draft content" } });
    expect(input()).toHaveValue("Nova draft content");

    // Switch to a group chat: isolated from both bots.
    rerenderWith({
      channelId: "chan-warroom",
      channelTitle: "War room",
      channelKind: "group",
      defaultBotId: null,
    });
    expect(input()).toHaveValue("");
    fireEvent.change(input(), { target: { value: "Group draft content" } });

    // Switch back to Atlas, then Nova, then Group: each retains its own draft.
    rerenderWith({
      channelId: "chan-atlas",
      channelTitle: "Atlas",
      channelKind: "bot_dm",
      defaultBotId: "bot-atlas",
    });
    expect(input()).toHaveValue("Atlas draft content");

    rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      channelKind: "bot_dm",
      defaultBotId: "bot-nova",
    });
    expect(input()).toHaveValue("Nova draft content");

    rerenderWith({
      channelId: "chan-warroom",
      channelTitle: "War room",
      channelKind: "group",
      defaultBotId: null,
    });
    expect(input()).toHaveValue("Group draft content");
  });

  it("preserves per-bot text and quoted reply across page refresh (localStorage)", async () => {
    const api = new DemoWorkspaceApi("personal");
    const sampleMsg: ChatMessage = {
      id: "msg-1",
      channelId: "chan-atlas",
      senderKind: "bot",
      senderBotId: "bot-atlas",
      senderName: "Atlas",
      content: "Quarterly report summary",
      createdAt: "2026-12-26T00:00:00Z",
    };
    vi.spyOn(api, "getChannelDetail").mockResolvedValue({
      channelId: "chan-atlas",
      messages: [sampleMsg],
    });

    const firstMount = renderChat({ api });
    await screen.findByText("Quarterly report summary");

    // Set a reply quote and type a draft for Atlas.
    fireEvent.click(screen.getByRole("button", { name: "Quote" }));
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Please expand section 2" } });

    // Switch to Nova and save a second draft.
    firstMount.rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
    });
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Check server metrics" } });

    // Unmount and wipe in-memory state while keeping localStorage (simulating page refresh).
    firstMount.view.unmount();
    resetChatDraftMemoryForTests({ clearStorage: false });

    const reloaded = renderChat({ api });
    expect(screen.getByRole("textbox")).toHaveValue("Please expand section 2");
    expect(screen.getByText(/Replying to\s+Atlas:\s+Quarterly report summary/)).toBeInTheDocument();

    reloaded.rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
    });
    expect(screen.getByRole("textbox")).toHaveValue("Check server metrics");
    expect(screen.queryByText(/Replying to\s+Atlas:\s+Quarterly report summary/)).toBeNull();
  });

  it("persists and restores per-bot drafts via the native PC desktop host store after app exit", async () => {
    const diskByScope = new Map<string, Record<string, unknown>>();
    const makeDesktopBridge = (): HostBridge => ({
      ...hostBridge,
      isDesktop: true,
      async readChatDrafts(scope) {
        return diskByScope.get(scope) ?? null;
      },
      async writeChatDrafts(scope, drafts) {
        diskByScope.set(scope, JSON.parse(JSON.stringify(drafts)));
      },
    });

    const firstSession = renderChat({ bridge: makeDesktopBridge() });
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Survives PC app exit" } });

    // Unmounting / exiting the desktop app flushes pending drafts to the native disk store.
    firstSession.view.unmount();
    await waitFor(() => {
      expect(diskByScope.get("personal|http://127.0.0.1:8787|personal|u1")).toBeDefined();
    });

    // Clear BOTH memory and localStorage to prove restoration comes from the PC host disk store.
    resetChatDraftMemoryForTests({ clearStorage: true });

    renderChat({ bridge: makeDesktopBridge() });
    await waitFor(() => {
      expect(screen.getByRole("textbox")).toHaveValue("Survives PC app exit");
    });
  });

  it("clears only the sent bot's draft on send and isolates spaces by authScope", async () => {
    const api = new DemoWorkspaceApi("personal");
    const first = renderChat({ api });

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Send to Atlas" } });
    first.rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
    });
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Keep for Nova" } });

    // Return to Atlas and send.
    first.rerenderWith({
      channelId: "chan-atlas",
      channelTitle: "Atlas",
      defaultBotId: "bot-atlas",
    });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));
    await waitFor(() => {
      expect(screen.getByRole("textbox")).toHaveValue("");
    });

    // Nova's draft must remain intact.
    first.rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
    });
    expect(screen.getByRole("textbox")).toHaveValue("Keep for Nova");

    // Switching to an enterprise space isolates drafts even for the same bot ID.
    first.rerenderWith({
      authScope: "enterprise|https://hub.example.com|ent-1|u1",
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
      isEnterprise: true,
    });
    expect(screen.getByRole("textbox")).toHaveValue("");
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Enterprise Nova draft" } });

    // Back to personal space: personal Nova draft is untouched.
    first.rerenderWith({
      authScope: "personal|http://127.0.0.1:8787|personal|u1",
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
      isEnterprise: false,
    });
    expect(screen.getByRole("textbox")).toHaveValue("Keep for Nova");
  });

  it("persists local and preuploaded draft attachments per bot across Web refresh and cleans up on send", async () => {
    const blobStore = new Map<string, Uint8Array>();
    const makeWebBridge = (): HostBridge => ({
      ...hostBridge,
      isDesktop: false,
      async writeChatDraftAttachment(scope, id, bytes) {
        blobStore.set(`${scope}::${id}`, new Uint8Array(bytes));
      },
      async readChatDraftAttachment(scope, id) {
        const found = blobStore.get(`${scope}::${id}`);
        return found ? new Uint8Array(found) : null;
      },
      async deleteChatDraftAttachment(scope, id) {
        blobStore.delete(`${scope}::${id}`);
      },
    });

    const api = new DemoWorkspaceApi("personal");
    const first = renderChat({ api, bridge: makeWebBridge() });

    // Attach a local PDF to Atlas via the file input and type a draft.
    const fileInput = document.querySelector('input[type="file"]') as HTMLInputElement;
    const pdfBytes = new Uint8Array([0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x37]);
    const file = new File([pdfBytes], "budget-q4.pdf", { type: "application/pdf" });
    Object.defineProperty(file, "arrayBuffer", {
      value: async () => pdfBytes.buffer,
    });
    fireEvent.change(fileInput, { target: { files: [file] } });
    await screen.findByText("budget-q4.pdf");
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Review this budget" } });

    // Switch to Nova and add a preuploaded follow-up attachment.
    first.rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
      queuedPrompt: {
        id: 1,
        text: "Check cloud deck",
        file: {
          kind: "preuploaded",
          name: "slides-deck.pptx",
          mimeType: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
          byteSize: 4096,
          uploadedAssetSha256: "sha256-cloud-deck",
          sourceLabel: "Cloud Drive",
        },
      },
    });
    await screen.findByText("slides-deck.pptx");
    expect(screen.queryByText("budget-q4.pdf")).toBeNull();

    // Simulate Web page refresh: unmount and clear in-memory caches while preserving localStorage & IndexedDB.
    first.view.unmount();
    await waitFor(() => expect(blobStore.size).toBe(1));
    resetChatDraftMemoryForTests({ clearStorage: false });

    const reloaded = renderChat({ api, bridge: makeWebBridge() });
    expect(screen.getByRole("textbox")).toHaveValue("Review this budget");
    await screen.findByText("budget-q4.pdf");

    // Verify Nova's preuploaded attachment survived refresh and stays isolated from Atlas.
    reloaded.rerenderWith({
      channelId: "chan-nova",
      channelTitle: "Nova",
      defaultBotId: "bot-nova",
    });
    expect(screen.getByRole("textbox")).toHaveValue("Check cloud deck");
    expect(screen.getByText("slides-deck.pptx")).toBeInTheDocument();
    expect(screen.queryByText("budget-q4.pdf")).toBeNull();

    // Return to Atlas, remove the attachment, and confirm the blob is deleted and stays removed on refresh.
    reloaded.rerenderWith({
      channelId: "chan-atlas",
      channelTitle: "Atlas",
      defaultBotId: "bot-atlas",
    });
    await screen.findByText("budget-q4.pdf");
    fireEvent.click(screen.getByRole("button", { name: /Remove budget-q4\.pdf/i }));
    await waitFor(() => expect(screen.queryByText("budget-q4.pdf")).toBeNull());
    await waitFor(() => expect(blobStore.size).toBe(0));

    reloaded.view.unmount();
    resetChatDraftMemoryForTests({ clearStorage: false });
    renderChat({ api, bridge: makeWebBridge() });
    expect(screen.getByRole("textbox")).toHaveValue("Review this budget");
    expect(screen.queryByText("budget-q4.pdf")).toBeNull();
  });

  it("persists local draft attachments across PC desktop exit via native host disk store", async () => {
    const diskByScope = new Map<string, Record<string, unknown>>();
    const blobStore = new Map<string, Uint8Array>();
    const makeDesktopBridge = (): HostBridge => ({
      ...hostBridge,
      isDesktop: true,
      async readChatDrafts(scope) {
        return diskByScope.get(scope) ?? null;
      },
      async writeChatDrafts(scope, drafts) {
        diskByScope.set(scope, JSON.parse(JSON.stringify(drafts)));
      },
      async writeChatDraftAttachment(scope, id, bytes) {
        blobStore.set(`${scope}::${id}`, new Uint8Array(bytes));
      },
      async readChatDraftAttachment(scope, id) {
        const found = blobStore.get(`${scope}::${id}`);
        return found ? new Uint8Array(found) : null;
      },
      async deleteChatDraftAttachment(scope, id) {
        blobStore.delete(`${scope}::${id}`);
      },
    });

    const first = renderChat({ bridge: makeDesktopBridge() });
    const fileInput = document.querySelector('input[type="file"]') as HTMLInputElement;
    const imgBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    const file = new File([imgBytes], "diagram.png", { type: "image/png" });
    Object.defineProperty(file, "arrayBuffer", {
      value: async () => imgBytes.buffer,
    });
    fireEvent.change(fileInput, { target: { files: [file] } });
    await screen.findByRole("button", { name: /Remove diagram\.png/i });

    // Exit desktop app and wipe BOTH memory and localStorage to prove full native disk restoration.
    first.view.unmount();
    await waitFor(() => {
      expect(diskByScope.size).toBe(1);
      expect(blobStore.size).toBe(1);
    });
    resetChatDraftMemoryForTests({ clearStorage: true });

    renderChat({ bridge: makeDesktopBridge() });
    await screen.findByRole("button", { name: /Remove diagram\.png/i });
  });
});
