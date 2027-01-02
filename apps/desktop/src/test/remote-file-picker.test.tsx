import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { ChatCardRenderer } from "../features/chat/ChatCards";
import { StorageAccessBlock } from "../features/plugins/StorageAccessBlock";
import { RemoteFilePickerModal } from "../features/storage/RemoteFilePickerModal";
import { BotSeatApiError, type WorkspaceApi } from "../lib/api-client";
import { MAX_FILE_OR_IMAGE_BYTES } from "../lib/attachments";
import type {
  BotSummary,
  PluginConnection,
  StorageCapabilities,
  StorageListResult,
  StorageRoot,
} from "../lib/types";

const FULL_CAPS: StorageCapabilities = {
  list: true,
  read: true,
  write: true,
  mkdir: true,
  move: true,
  delete: true,
  search: true,
  thumbnails: false,
  multiRoot: true,
  scopedDirectoryGrant: true,
  exportableDocs: false,
};

function createStorageMockApi() {
  const roots: StorageRoot[] = [
    { id: "vol-a", name: "Share A", kind: "share", readOnly: false },
    { id: "vol-b", name: "Share B", kind: "share", readOnly: true },
  ];

  const listStorageRoots = vi.fn(async () => roots);
  const listStorageEntries = vi.fn(
    async (
      _connectionId: string,
      params?: { rootId?: string; parentId?: string; q?: string },
    ): Promise<StorageListResult> => {
      const rootId = params?.rootId ?? "vol-a";
      if (rootId === "vol-a" && !params?.parentId) {
        return {
          rootId: "vol-a",
          entries: [
            {
              id: "/docs",
              rootId: "vol-a",
              name: "docs",
              path: "/docs",
              isDir: true,
              hasThumbnail: false,
            },
            {
              id: "/huge.bin",
              rootId: "vol-a",
              name: "huge.bin",
              path: "/huge.bin",
              isDir: false,
              byteSize: MAX_FILE_OR_IMAGE_BYTES + 1024,
              mimeType: "application/octet-stream",
              hasThumbnail: false,
            },
          ],
        };
      }
      if (rootId === "vol-a" && params?.parentId === "/docs") {
        return {
          rootId: "vol-a",
          parentId: "/docs",
          entries: [
            {
              id: "/docs/report.pdf",
              rootId: "vol-a",
              parentId: "/docs",
              name: "report.pdf",
              path: "/docs/report.pdf",
              isDir: false,
              byteSize: 2048,
              mimeType: "application/pdf",
              hasThumbnail: false,
            },
          ],
        };
      }
      // vol-b ALSO has a file with identical itemId `/docs/report.pdf`!
      return {
        rootId: "vol-b",
        entries: [
          {
            id: "/docs/report.pdf",
            rootId: "vol-b",
            name: "report.pdf",
            path: "/docs/report.pdf",
            isDir: false,
            byteSize: 4096,
            mimeType: "application/pdf",
            hasThumbnail: false,
          },
          {
            id: "/public",
            rootId: "vol-b",
            name: "public",
            path: "/public",
            isDir: true,
            hasThumbnail: false,
          },
        ],
      };
    },
  );

  let importAttempt = 0;
  const importStorageFiles = vi.fn(async (_connId: string, items: Array<{ clientItemId: string; rootId: string; itemId: string; name?: string }>) => {
    importAttempt += 1;
    if (importAttempt === 1) {
      // First item succeeds, second fails transiently
      return {
        results: items.map((it, idx) =>
          idx === 0
            ? {
                clientItemId: it.clientItemId,
                rootId: it.rootId,
                itemId: it.itemId,
                ok: true,
                asset: {
                  sha256: "1".repeat(64),
                  byteSize: 2048,
                  mimeType: "application/pdf",
                  fileName: it.name ?? "report.pdf",
                },
              }
            : {
                clientItemId: it.clientItemId,
                rootId: it.rootId,
                itemId: it.itemId,
                ok: false,
                error: { code: "upstream_timeout", message: "Timeout" },
              },
        ),
      };
    }
    return {
      results: items.map((it) => ({
        clientItemId: it.clientItemId,
        rootId: it.rootId,
        itemId: it.itemId,
        ok: true,
        asset: {
          sha256: "2".repeat(64),
          byteSize: 4096,
          mimeType: "application/pdf",
          fileName: it.name ?? "report.pdf",
        },
      })),
    };
  });

  const api = {
    listStorageRoots,
    listStorageEntries,
    importStorageFiles,
  } as unknown as WorkspaceApi;

  return { api, listStorageRoots, listStorageEntries, importStorageFiles };
}

describe("Spec 017 Stage 5 — RemoteFilePickerModal, StorageAccessBlock & plugin_tool_write Card", () => {
  it("supports cross-root/cross-folder multi-select with identical itemId, disables oversize files, and retries partial import failures", async () => {
    const { api, importStorageFiles } = createStorageMockApi();
    const onFilesImported = vi.fn();
    const onOpenChange = vi.fn();

    render(
      <TooltipProvider>
        <RemoteFilePickerModal
          open
          onOpenChange={onOpenChange}
          api={api}
          connectionId="conn-nas"
          connectionTitle="Synology NAS"
          capabilities={FULL_CAPS}
          locale="en-US"
          mode="files"
          onFilesImported={onFilesImported}
        />
      </TooltipProvider>,
    );

    // Wait for Share A root listing
    await screen.findByTestId("storage-entry-/docs");
    // Clicking oversize file must NOT select it
    fireEvent.click(screen.getByTestId("storage-entry-/huge.bin"));
    expect(screen.queryByTestId("storage-selected-tray")).toBeNull();

    // Open `/docs` in Share A and select `/docs/report.pdf`
    fireEvent.click(screen.getByTestId("storage-entry-/docs"));
    await screen.findByTestId("storage-entry-/docs/report.pdf");
    fireEvent.click(screen.getByTestId("storage-entry-/docs/report.pdf"));
    expect(screen.getByTestId("storage-selected-tray")).toHaveTextContent("1 selected");

    // Switch to Share B and ALSO select `/docs/report.pdf` (same itemId, different rootId!)
    fireEvent.click(screen.getByRole("button", { name: /Share B/ }));
    await screen.findByTestId("storage-entry-/public");
    fireEvent.click(screen.getByTestId("storage-entry-/docs/report.pdf"));
    expect(screen.getByTestId("storage-selected-tray")).toHaveTextContent("2 selected");

    // Confirm import -> partial failure on item 2
    fireEvent.click(screen.getByTestId("storage-picker-confirm"));
    await screen.findByRole("button", { name: "Retry failed" });
    expect(importStorageFiles).toHaveBeenCalledTimes(1);
    expect(onFilesImported).not.toHaveBeenCalled();

    // Retry failed -> now both assets delivered to composer!
    fireEvent.click(screen.getByRole("button", { name: "Retry failed" }));
    await waitFor(() => {
      expect(onFilesImported).toHaveBeenCalledTimes(1);
    });
    const delivered = onFilesImported.mock.calls[0]![0];
    expect(delivered).toHaveLength(2);
    expect(delivered[0].uploadedAssetSha256).toBe("1".repeat(64));
    expect(delivered[1].uploadedAssetSha256).toBe("2".repeat(64));
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("shows re-authorize banner on HTTP 424 storage_auth_expired", async () => {
    const onReauthorize = vi.fn();
    const api = {
      listStorageRoots: vi.fn(async () => {
        throw new BotSeatApiError({
          status: 424,
          code: "storage_auth_expired",
          message: "Token expired",
        });
      }),
      listStorageEntries: vi.fn(),
    } as unknown as WorkspaceApi;

    render(
      <TooltipProvider>
        <RemoteFilePickerModal
          open
          onOpenChange={() => {}}
          api={api}
          connectionId="conn-gd"
          connectionTitle="Google Drive"
          capabilities={FULL_CAPS}
          locale="en-US"
          mode="files"
          onReauthorize={onReauthorize}
        />
      </TooltipProvider>,
    );

    const btn = await screen.findByRole("button", { name: "Re-authorize in Plugin Center" });
    fireEvent.click(btn);
    expect(onReauthorize).toHaveBeenCalledTimes(1);
  });

  it("outputs structured cross-root StorageScope[] in mode='folders'", async () => {
    const { api } = createStorageMockApi();
    const onFoldersConfirmed = vi.fn();

    render(
      <TooltipProvider>
        <RemoteFilePickerModal
          open
          onOpenChange={() => {}}
          api={api}
          connectionId="conn-nas"
          connectionTitle="Synology NAS"
          capabilities={FULL_CAPS}
          locale="en-US"
          mode="folders"
          onFoldersConfirmed={onFoldersConfirmed}
        />
      </TooltipProvider>,
    );

    const selA = await screen.findByTestId("select-folder-/docs");
    fireEvent.click(selA);
    fireEvent.click(screen.getByRole("button", { name: /Share B/ }));
    const selB = await screen.findByTestId("select-folder-/public");
    fireEvent.click(selB);

    fireEvent.click(screen.getByTestId("storage-picker-confirm"));
    expect(onFoldersConfirmed).toHaveBeenCalledWith([
      { rootId: "vol-a", folderId: "/docs", path: "/docs", label: "/docs" },
      { rootId: "vol-b", folderId: "/public", path: "/public", label: "/public" },
    ]);
  });

  it("supports direct shared-folder selection, select-all shares, and select-all in current folder", async () => {
    const { api } = createStorageMockApi();
    const onFoldersConfirmed = vi.fn();

    render(
      <TooltipProvider>
        <RemoteFilePickerModal
          open
          onOpenChange={() => {}}
          api={api}
          connectionId="conn-nas"
          connectionTitle="Synology NAS"
          capabilities={FULL_CAPS}
          locale="en-US"
          mode="folders"
          onFoldersConfirmed={onFoldersConfirmed}
        />
      </TooltipProvider>,
    );

    // Wait for Share A to load; select subfolder `/docs` via "Select all in folder" checkbox
    await screen.findByTestId("select-folder-/docs");
    fireEvent.click(screen.getByTestId("storage-select-all-current"));
    expect(screen.getByTestId("storage-selected-folders-tray")).toHaveTextContent("1");

    // Now directly check the whole shared folder `Share A` -> subsumes `/docs` under `vol-a`
    fireEvent.click(screen.getByTestId("select-root-vol-a"));
    expect(screen.getByTestId("storage-selected-folders-tray")).toHaveTextContent("1");
    expect(screen.getByTestId("storage-selected-folders-tray")).toHaveTextContent("Share A");

    // Click "Select all shares" -> selects both Share A and Share B
    fireEvent.click(screen.getByTestId("storage-select-all-roots"));
    expect(screen.getByTestId("storage-selected-folders-tray")).toHaveTextContent("2");
    expect(screen.getByTestId("storage-selected-folders-tray")).toHaveTextContent("Share B");

    // Clicking "Select all shares" again clears all roots, then clicking once more re-selects all
    fireEvent.click(screen.getByTestId("storage-select-all-roots"));
    expect(screen.queryByTestId("storage-selected-folders-tray")).toBeNull();
    fireEvent.click(screen.getByTestId("storage-select-all-roots"));
    expect(screen.getByTestId("storage-selected-folders-tray")).toHaveTextContent("2");

    fireEvent.click(screen.getByTestId("storage-picker-confirm"));
    expect(onFoldersConfirmed).toHaveBeenCalledWith([
      { rootId: "vol-a", folderId: null, path: "/", label: "Share A" },
      { rootId: "vol-b", folderId: null, path: "/", label: "Share B" },
    ]);
  });

  it("manages per-bot grants via add-record flow in StorageAccessBlock and respects enterpriseLocked readonly", async () => {
    const bots: BotSummary[] = [
      { id: "bot-1", name: "Alpha", isPrimary: true } as BotSummary,
      { id: "bot-2", name: "Beta", isPrimary: false } as BotSummary,
    ];
    const conn: PluginConnection = {
      id: "conn-1",
      pluginKey: "webdav-nas",
      accountLabel: "Home NAS",
      status: "ready",
      lastError: null,
      values: {},
      secretsConfigured: {},
      deviceLink: null,
    };
    let storedGrants: Array<{
      connectionId: string;
      botId: string;
      permissions: string[];
      allowedScopes: unknown[];
      requireWriteApproval: boolean;
    }> = [];
    const getStorageBotAccess = vi.fn(async () => ({
      connectionId: "conn-1",
      pluginKey: "webdav-nas",
      accountLabel: "Home NAS",
      capabilities: FULL_CAPS,
      enterpriseLocked: false,
      grants: storedGrants,
    }));
    const patchStorageBotAccess = vi.fn(
      async (
        _cid: string,
        botId: string,
        patch: { permissions: string[]; allowedScopes: unknown[]; requireWriteApproval: boolean },
      ) => {
        storedGrants = storedGrants.filter((g) => g.botId !== botId);
        if (patch.permissions.length > 0) {
          storedGrants = [...storedGrants, { connectionId: "conn-1", botId, ...patch }];
        }
        return {
          connectionId: "conn-1",
          pluginKey: "webdav-nas",
          accountLabel: "Home NAS",
          capabilities: FULL_CAPS,
          enterpriseLocked: false,
          grants: storedGrants,
        };
      },
    );

    const api = { getStorageBotAccess, patchStorageBotAccess } as unknown as WorkspaceApi;

    const { rerender } = render(
      <TooltipProvider>
        <StorageAccessBlock
          api={api}
          connection={conn}
          pluginTitle="WebDAV NAS"
          capabilities={FULL_CAPS}
          bots={bots}
          locale="en-US"
        />
      </TooltipProvider>,
    );

    // Initially no grant records are listed (all bots default deny)
    await screen.findByTestId("storage-grants-empty-conn-1");
    expect(screen.queryByTestId("storage-bot-grant-row-bot-1")).toBeNull();
    expect(screen.queryByTestId("storage-bot-grant-row-bot-2")).toBeNull();

    // Click "Add permission" -> choose Beta -> select Read & Write -> Save
    fireEvent.click(screen.getByTestId("add-storage-grant-conn-1"));
    const botSelect = await screen.findByTestId("storage-grant-bot-select");
    fireEvent.click(botSelect);
    fireEvent.click(await screen.findByRole("option", { name: "Beta" }));
    fireEvent.click(screen.getByTestId("storage-grant-preset-rw"));
    fireEvent.click(screen.getByTestId("storage-grant-modal-save"));

    await waitFor(() => {
      expect(patchStorageBotAccess).toHaveBeenCalledWith("conn-1", "bot-2", {
        permissions: ["list", "read", "write"],
        allowedScopes: [],
        requireWriteApproval: true,
      });
    });

    // Only Beta appears in the permission record list; Alpha remains unlisted (default deny)
    await screen.findByTestId("storage-bot-grant-row-bot-2");
    expect(screen.queryByTestId("storage-bot-grant-row-bot-1")).toBeNull();

    // Enterprise locked renders readonly banner and hides add/edit/remove actions
    rerender(
      <TooltipProvider>
        <StorageAccessBlock
          api={api}
          connection={conn}
          pluginTitle="WebDAV NAS"
          capabilities={FULL_CAPS}
          bots={bots}
          locale="en-US"
          enterpriseLocked
        />
      </TooltipProvider>,
    );
    expect(
      screen.getByText(/locked by enterprise policy and displayed read-only/i),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("add-storage-grant-conn-1")).toBeNull();
    expect(screen.queryByTestId("edit-storage-grant-bot-2")).toBeNull();
    expect(screen.queryByTestId("remove-storage-grant-bot-2")).toBeNull();

    // Unlock and remove Beta's record -> reverts to empty default-deny state
    rerender(
      <TooltipProvider>
        <StorageAccessBlock
          api={api}
          connection={conn}
          pluginTitle="WebDAV NAS"
          capabilities={FULL_CAPS}
          bots={bots}
          locale="en-US"
        />
      </TooltipProvider>,
    );
    fireEvent.click(screen.getByTestId("remove-storage-grant-bot-2"));
    await waitFor(() => {
      expect(patchStorageBotAccess).toHaveBeenLastCalledWith("conn-1", "bot-2", {
        permissions: [],
        allowedScopes: [],
        requireWriteApproval: true,
      });
    });
    await screen.findByTestId("storage-grants-empty-conn-1");
  });

  it("renders plugin_tool_write approval card with 3 actions", async () => {
    const onActOnPluginWrite = vi.fn(async () => {});
    render(
      <TooltipProvider>
        <ChatCardRenderer
          locale="en-US"
          card={{
            kind: "plugin_tool_write",
            cardId: "m-1",
            approvalId: "appr-99",
            connectionId: "conn-1",
            pluginKey: "webdav-nas",
            toolName: "storage_write",
            storageSummary: "Write /allowed/summary.md",
            argumentsPreview: '{"fileName":"summary.md"}',
            cardState: "pending",
            isStorageWrite: true,
          }}
          onActOnPluginWrite={onActOnPluginWrite}
        />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "Approve once" }));
    await waitFor(() => expect(onActOnPluginWrite).toHaveBeenCalledWith("approve_once", "appr-99"));

    fireEvent.click(
      screen.getByRole("button", {
        name: "Always allow this bot to write to or delete from this drive",
      }),
    );
    await waitFor(() =>
      expect(onActOnPluginWrite).toHaveBeenCalledWith("approve_always", "appr-99"),
    );

    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    await waitFor(() => expect(onActOnPluginWrite).toHaveBeenCalledWith("deny", "appr-99"));
  });

  it("renders generic plugin_tool_write card with always-allow scope menu, plugin risk warning modal, and approved badges", async () => {
    const onActOnPluginWrite = vi.fn(async () => {});
    const { rerender } = render(
      <TooltipProvider>
        <ChatCardRenderer
          locale="zh-CN"
          card={{
            kind: "plugin_tool_write",
            cardId: "m-notion-1",
            approvalId: "appr-notion-1",
            connectionId: "conn-notion",
            pluginKey: "notion",
            toolName: "notion-create-pages",
            cardState: "pending",
            isStorageWrite: false,
          }}
          onActOnPluginWrite={onActOnPluginWrite}
        />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByRole("button", { name: "批准本次" }));
    await waitFor(() =>
      expect(onActOnPluginWrite).toHaveBeenCalledWith("approve_once", "appr-notion-1"),
    );

    // Open "始终允许" menu -> choose "仅此工具"
    fireEvent.keyDown(screen.getByRole("button", { name: "始终允许" }), { key: "Enter" });
    const onlyToolItem = await screen.findByRole("menuitem", { name: "仅此工具" });
    fireEvent.click(onlyToolItem);
    await waitFor(() =>
      expect(onActOnPluginWrite).toHaveBeenCalledWith("approve_always", "appr-notion-1"),
    );

    // Open "始终允许" menu -> choose "此插件的所有工具" -> risk warning modal must appear first
    onActOnPluginWrite.mockClear();
    fireEvent.keyDown(screen.getByRole("button", { name: "始终允许" }), { key: "Enter" });
    const allToolsItem = await screen.findByRole("menuitem", { name: "此插件的所有工具" });
    expect(allToolsItem).toHaveAttribute("data-danger");
    fireEvent.click(allToolsItem);

    expect(await screen.findByText("确认始终允许「notion」的所有工具？")).toBeTruthy();
    expect(onActOnPluginWrite).not.toHaveBeenCalled();

    // Cancel in warning modal does not trigger approval
    fireEvent.click(screen.getByRole("button", { name: "取消" }));
    await waitFor(() =>
      expect(screen.queryByText("确认始终允许「notion」的所有工具？")).toBeNull(),
    );
    expect(onActOnPluginWrite).not.toHaveBeenCalled();

    // Re-open and confirm -> triggers approve_always_plugin
    fireEvent.keyDown(screen.getByRole("button", { name: "始终允许" }), { key: "Enter" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "此插件的所有工具" }));
    fireEvent.click(await screen.findByRole("button", { name: "确认始终允许所有工具" }));
    await waitFor(() =>
      expect(onActOnPluginWrite).toHaveBeenCalledWith("approve_always_plugin", "appr-notion-1"),
    );

    rerender(
      <TooltipProvider>
        <ChatCardRenderer
          locale="zh-CN"
          card={{
            kind: "plugin_tool_write",
            cardId: "m-notion-1",
            approvalId: "appr-notion-1",
            connectionId: "conn-notion",
            pluginKey: "notion",
            toolName: "notion-create-pages",
            cardState: "approved",
            approvedAlways: false,
            isStorageWrite: false,
          }}
        />
      </TooltipProvider>,
    );
    expect(screen.getByText("已批准")).toBeTruthy();

    rerender(
      <TooltipProvider>
        <ChatCardRenderer
          locale="zh-CN"
          card={{
            kind: "plugin_tool_write",
            cardId: "m-notion-1",
            approvalId: "appr-notion-1",
            connectionId: "conn-notion",
            pluginKey: "notion",
            toolName: "notion-create-pages",
            cardState: "approved",
            approvedAlways: true,
            approvedAlwaysScope: "tool",
            isStorageWrite: false,
          }}
        />
      </TooltipProvider>,
    );
    expect(screen.getByText("已始终允许")).toBeTruthy();

    rerender(
      <TooltipProvider>
        <ChatCardRenderer
          locale="zh-CN"
          card={{
            kind: "plugin_tool_write",
            cardId: "m-notion-1",
            approvalId: "appr-notion-1",
            connectionId: "conn-notion",
            pluginKey: "notion",
            toolName: "notion-create-pages",
            cardState: "approved",
            approvedAlways: true,
            approvedAlwaysScope: "plugin",
            isStorageWrite: false,
          }}
        />
      </TooltipProvider>,
    );
    expect(screen.getByText("已始终允许此插件")).toBeTruthy();
  });
});
