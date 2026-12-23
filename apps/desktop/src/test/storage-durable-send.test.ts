import { describe, expect, it, vi } from "vitest";
import {
  HttpWorkspaceApi,
  mapMetadataToInteractiveCard,
  normalizeComposerStorageConnection,
  normalizeStorageBotAccess,
} from "../lib/api-client";
import { DEFAULT_HOST_PREFS, type HostBridge } from "../lib/host-bridge";
import type { ChatMessage, DurableSendJournal } from "../lib/types";
import { DurableSendScheduler } from "../stores/durable-send";

function createTestBridge() {
  const journals = new Map<string, DurableSendJournal>();
  const staged = new Map<string, Uint8Array>();
  const stageSpy = vi.fn(async (scope: string, stagingId: string, bytes: Uint8Array) => {
    staged.set(`${scope}::${stagingId}`, new Uint8Array(bytes));
    return { stagingId, byteSize: bytes.byteLength, sha256: `local-sha-${stagingId}` };
  });
  const discardSpy = vi.fn(async (scope: string, stagingId: string) => {
    // Mimics Tauri Rust strict UUID validation: empty string must throw!
    if (!/^[0-9a-f-]{36}$/i.test(stagingId)) {
      throw new Error(`Invalid staging UUID: '${stagingId}'`);
    }
    staged.delete(`${scope}::${stagingId}`);
  });
  const pruneSpy = vi.fn(async (_scope: string, keepIds: string[]) => {
    for (const id of keepIds) {
      if (!/^[0-9a-f-]{36}$/i.test(id)) {
        throw new Error(`Invalid keep UUID: '${id}'`);
      }
    }
    return 0;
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
        backend: "css-fallback",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: false,
        supportsLiquidGlass: false,
      };
    },
    async setNativeGlassEnabled() {
      return {
        backend: "css-fallback",
        platform: "macos",
        osMajorVersion: 27,
        reduceTransparency: false,
        nativeGlassDisabled: true,
        supportsLiquidGlass: false,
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
    durableSendStageFile: stageSpy,
    async durableSendReadStaged(scope, stagingId) {
      const found = staged.get(`${scope}::${stagingId}`);
      if (!found) throw new Error(`Missing staged ${stagingId}`);
      return new Uint8Array(found);
    },
    durableSendDiscardStaged: discardSpy,
    durableSendPruneOrphans: pruneSpy,
  };

  return { bridge, journals, staged, stageSpy, discardSpy, pruneSpy };
}

describe("Spec 017 Task 4.3 — Mixed local + preuploaded DurableSendScheduler & HTTP 424 isolation", () => {
  it("handles mixed local + preuploaded attachments without touching local staging for preuploaded items", async () => {
    const { bridge, stageSpy, discardSpy, pruneSpy } = createTestBridge();
    const uploadAsset = vi.fn(async (name: string, mimeType: string, bytes: Uint8Array) => ({
      sha256: "b".repeat(64),
      byteSize: bytes.byteLength,
      mimeType,
      fileName: name,
    }));
    const sendChannelMessage = vi.fn(
      async (
        channelId: string,
        content: string,
        _replyToId?: string | null,
        options?: {
          clientId?: string;
          attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>;
        },
      ): Promise<ChatMessage> => ({
        id: "msg-1",
        channelId,
        senderKind: "user",
        senderName: "Owner",
        content,
        createdAt: new Date().toISOString(),
        nonce: options?.clientId,
      }),
    );

    const api = {
      uploadAsset,
      sendChannelMessage,
    } as unknown as HttpWorkspaceApi;

    const scheduler = new DurableSendScheduler({
      scope: "acct-s17",
      api,
      bridge,
      baseBackoffMs: 10,
      maxBackoffMs: 50,
    });

    const preSha = "a".repeat(64);
    await scheduler.enqueue({
      channelId: "ch-1",
      content: "",
      attachments: [
        {
          kind: "preuploaded",
          name: "云盘报告.pdf",
          mimeType: "application/pdf",
          byteSize: 4096,
          uploadedAssetSha256: preSha,
          sourceLabel: "群晖 NAS",
        },
        {
          kind: "local",
          name: "notes.txt",
          mimeType: "text/plain",
          bytes: new TextEncoder().encode("local body"),
        },
      ],
    });
    await scheduler.flush(true);

    // Only the local file was staged & uploaded & discarded
    expect(stageSpy).toHaveBeenCalledTimes(1);
    expect(uploadAsset).toHaveBeenCalledTimes(1);
    expect(discardSpy).toHaveBeenCalledTimes(1);
    expect(sendChannelMessage).toHaveBeenCalledTimes(1);
    const [, sentContent, , sentOpts] = sendChannelMessage.mock.calls[0]!;
    expect(sentContent).toBe("");
    expect(sentOpts?.attachments).toEqual([
      { sha256: preSha, fileName: "云盘报告.pdf", mimeType: "application/pdf", byteSize: 4096 },
      { sha256: "b".repeat(64), fileName: "notes.txt", mimeType: "text/plain", byteSize: 10 },
    ]);

    // Enqueue a preuploaded-only message while failing, restoreAndFlush, then discard:
    // pruneOrphans and discard must NEVER pass empty/invalid stagingId!
    sendChannelMessage.mockRejectedValue(new Error("offline"));
    const failedEntry = await scheduler.enqueue({
      channelId: "ch-1",
      content: "",
      attachments: [
        {
          kind: "preuploaded",
          name: "nas-only.md",
          mimeType: "text/markdown",
          byteSize: 128,
          uploadedAssetSha256: preSha,
        },
      ],
    });
    await scheduler.flush(true);
    expect(scheduler.getItems()).toHaveLength(1);

    // Simulate restart restoreAndFlush
    const restoredScheduler = new DurableSendScheduler({
      scope: "acct-s17",
      api,
      bridge,
      baseBackoffMs: 10,
      maxBackoffMs: 50,
    });
    await restoredScheduler.restoreAndFlush();
    expect(pruneSpy).toHaveBeenCalledWith("acct-s17", []);
    await restoredScheduler.discard(failedEntry.nonce);
    // discardSpy was still only called once (from the earlier local file)
    expect(discardSpy).toHaveBeenCalledTimes(1);
    scheduler.dispose();
    restoredScheduler.dispose();
  });

  it("never triggers onUnauthorized on HTTP 424 storage_auth_expired and preserves empty content on pure-attachment send", async () => {
    const onUnauthorized = vi.fn();
    let capturedBody: Record<string, unknown> | undefined;
    const fetchImpl = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url.includes("/storage/entries")) {
        return new Response(
          JSON.stringify({
            error: { code: "storage_auth_expired", message: "Upstream drive token expired" },
          }),
          { status: 424, headers: { "Content-Type": "application/json" } },
        );
      }
      if (url.includes("/messages")) {
        capturedBody = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
        return new Response(
          JSON.stringify({
            message: {
              id: "m-pure-att",
              channelId: "ch-1",
              senderKind: "user",
              senderName: "Owner",
              content: "",
              createdAt: new Date().toISOString(),
            },
          }),
          { status: 202, headers: { "Content-Type": "application/json" } },
        );
      }
      return new Response("{}", { status: 200 });
    });

    const api = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => "session-tok",
      onUnauthorized,
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });

    await expect(api.listStorageEntries("conn-1")).rejects.toMatchObject({
      status: 424,
      code: "storage_auth_expired",
    });
    expect(onUnauthorized).not.toHaveBeenCalled();

    const sent = await api.sendChannelMessage("ch-1", "", null, {
      clientId: "cid-1",
      attachments: [
        {
          sha256: "c".repeat(64),
          fileName: "report.pdf",
          mimeType: "application/pdf",
          byteSize: 2048,
        },
      ],
    });
    expect(sent.content).toBe("");
    expect(capturedBody?.content).toBe("");
  });

  it("aligns all 4 storage wire formats with real Rust server responses and sends query param on search", async () => {
    // 5c: localized pluginName object + iconUrl from GET /api/plugins/composer
    const composerConn = normalizeComposerStorageConnection({
      connectionId: "c-1",
      pluginKey: "webdav-nas",
      pluginName: { en: "WebDAV NAS", zhCn: "WebDAV 网盘" },
      accountLabel: "Home NAS",
      providerKind: "nas",
      capabilities: { multiRoot: false, search: true },
      iconUrl: "https://example.com/nas.svg",
    });
    expect(composerConn.pluginName).toBe("WebDAV 网盘");
    expect(composerConn.pluginName).not.toBe("[object Object]");
    expect(composerConn.icon).toBe("https://example.com/nas.svg");

    // 5a: PATCH /storage/bot-access/{botId} returns full grants OR single grant
    const fromGrants = normalizeStorageBotAccess(
      {
        connectionId: "c-1",
        grants: [{ botId: "b-1", permissions: ["read"], allowedScopes: [], requireWriteApproval: true }],
      },
      "c-1",
    );
    expect(fromGrants.grants).toHaveLength(1);
    const fromSingleGrant = normalizeStorageBotAccess(
      {
        connectionId: "c-1",
        grant: { botId: "b-2", permissions: ["browse"], allowedScopes: [], requireWriteApproval: true },
      },
      "c-1",
    );
    expect(fromSingleGrant.grants).toHaveLength(1);
    expect(fromSingleGrant.grants[0]?.botId).toBe("b-2");

    // 5d: plugin-tool-write card normalizes approved_once/approved_always & summary
    const cardOnce = mapMetadataToInteractiveCard(
      {
        cardType: "plugin-tool-write",
        cardState: "approved_once",
        approvalType: "storage_bot_write",
        approvalId: "appr-1",
        connectionId: "c-1",
        pluginKey: "webdav-nas",
        toolName: "storage_write",
        summary: "Write /allowed/summary.md",
      },
      "msg-card-1",
      "bot",
      "b-1",
    );
    expect(cardOnce?.kind).toBe("plugin_tool_write");
    if (cardOnce?.kind === "plugin_tool_write") {
      expect(cardOnce.cardState).toBe("approved");
      expect(cardOnce.storageSummary).toBe("Write /allowed/summary.md");
      expect(cardOnce.isStorageWrite).toBe(true);
    }

    // 5b: listStorageEntries sends `query=...` (matching StorageEntriesQuery::query)
    let requestedUrl = "";
    const fetchImpl = vi.fn(async (input: RequestInfo | URL) => {
      requestedUrl = String(input);
      return new Response(JSON.stringify({ rootId: "root", entries: [] }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });
    const api = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => "tok",
      fetchImpl: fetchImpl as unknown as typeof fetch,
    });
    await api.listStorageEntries("c-1", { rootId: "root", q: "budget" });
    expect(requestedUrl).toContain("query=budget");
  });
});
