import { useCallback, useEffect, useMemo, useState } from "react";
import { Folder, HardDrive, Lock, Pencil, Plus, Shield, Trash2, X } from "lucide-react";
import { Badge, Banner, Button, IconButton, Modal, Spinner, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  PluginConnection,
  StorageBotGrant,
  StorageCapabilities,
  StoragePermission,
  StorageScope,
} from "../../lib/types";
import { RemoteFilePickerModal } from "../storage/RemoteFilePickerModal";

export interface StorageAccessBlockProps {
  api: WorkspaceApi | null;
  connection: PluginConnection;
  pluginTitle: string;
  capabilities: StorageCapabilities;
  bots: BotSummary[];
  locale: Locale;
  readonly?: boolean;
  enterpriseLocked?: boolean;
}

interface GrantRecord {
  botId: string;
  permissions: StoragePermission[];
  allowedScopes: StorageScope[];
  requireWriteApproval: boolean;
}

interface EditorState {
  mode: "add" | "edit";
  botId: string;
  permissions: StoragePermission[];
  allowedScopes: StorageScope[];
  requireWriteApproval: boolean;
  saving: boolean;
  error: string | null;
}

function normalizePermissions(perms: StoragePermission[]): StoragePermission[] {
  const set = new Set<StoragePermission>(perms);
  if (set.has("read")) {
    set.add("list");
  }
  const order: StoragePermission[] = ["list", "read", "write", "delete"];
  return order.filter((p) => set.has(p));
}

function defaultInitialPermissions(caps: StorageCapabilities): StoragePermission[] {
  if (caps.read) return normalizePermissions(["list", "read"]);
  if (caps.list) return ["list"];
  if (caps.write) return ["write"];
  return [];
}

function presetFor(perms: StoragePermission[]): "ro" | "rw" | "full" | "custom" {
  const s = new Set(perms);
  if (s.size === 2 && s.has("list") && s.has("read")) return "ro";
  if (s.size === 3 && s.has("list") && s.has("read") && s.has("write")) return "rw";
  if (s.size === 4) return "full";
  return "custom";
}

function presetLabelKey(preset: "ro" | "rw" | "full" | "custom"): AppMessageKey {
  switch (preset) {
    case "ro":
      return "storageAccessPresetReadOnly";
    case "rw":
      return "storageAccessPresetReadWrite";
    case "full":
      return "storageAccessPresetFull";
    case "custom":
      return "storageAccessPresetCustom";
  }
}

function presetTone(preset: "ro" | "rw" | "full" | "custom"): "info" | "warning" | "danger" | "neutral" {
  switch (preset) {
    case "ro":
      return "info";
    case "rw":
      return "warning";
    case "full":
      return "danger";
    case "custom":
      return "neutral";
  }
}

function permLabelKey(perm: StoragePermission): AppMessageKey {
  switch (perm) {
    case "list":
      return "storageAccessPermList";
    case "read":
      return "storageAccessPermRead";
    case "write":
      return "storageAccessPermWrite";
    case "delete":
      return "storageAccessPermDelete";
  }
}

function isWholeRootScope(scope: StorageScope): boolean {
  return !scope.folderId && (!scope.path || scope.path === "/");
}

function formatScopeLabel(scope: StorageScope): string {
  if (isWholeRootScope(scope)) {
    return scope.label || scope.rootId;
  }
  const prefix = scope.rootId !== "root" ? `${scope.rootId}:` : "";
  return `${prefix}${scope.label || scope.path || scope.folderId || "/"}`;
}

function toGrantRecords(rawGrants: StorageBotGrant[] | undefined): GrantRecord[] {
  const out: GrantRecord[] = [];
  for (const g of rawGrants ?? []) {
    const perms = normalizePermissions(g.permissions ?? []);
    if (perms.length === 0) continue;
    out.push({
      botId: g.botId,
      permissions: perms,
      allowedScopes: Array.isArray(g.allowedScopes) ? g.allowedScopes : [],
      requireWriteApproval: g.requireWriteApproval !== false,
    });
  }
  return out;
}

export function StorageAccessBlock({
  api,
  connection,
  pluginTitle,
  capabilities,
  bots,
  locale,
  readonly = false,
  enterpriseLocked = false,
}: StorageAccessBlockProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [serverLocked, setServerLocked] = useState(false);
  const [effectiveCaps, setEffectiveCaps] = useState<StorageCapabilities>(capabilities);
  const [grants, setGrants] = useState<GrantRecord[]>([]);
  const [removingBotId, setRemovingBotId] = useState<string | null>(null);
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [folderPickerOpen, setFolderPickerOpen] = useState(false);

  const effectiveReadonly = readonly || enterpriseLocked || serverLocked;

  const botsById = useMemo(() => new Map(bots.map((b) => [b.id, b])), [bots]);
  const grantedBotIds = useMemo(() => new Set(grants.map((g) => g.botId)), [grants]);
  const availableBotsToAdd = useMemo(
    () => bots.filter((b) => !grantedBotIds.has(b.id)),
    [bots, grantedBotIds],
  );

  const loadGrants = useCallback(async () => {
    if (!api?.getStorageBotAccess) return;
    setLoading(true);
    setLoadError(null);
    try {
      const snap = await api.getStorageBotAccess(connection.id);
      if (snap.capabilities) setEffectiveCaps(snap.capabilities);
      setServerLocked(Boolean(snap.enterpriseLocked));
      setGrants(toGrantRecords(snap.grants));
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [api, connection.id]);

  useEffect(() => {
    void loadGrants();
  }, [loadGrants, connection.status]);

  const openAddModal = () => {
    if (effectiveReadonly || availableBotsToAdd.length === 0) return;
    setActionError(null);
    setEditor({
      mode: "add",
      botId: availableBotsToAdd[0]!.id,
      permissions: defaultInitialPermissions(effectiveCaps),
      allowedScopes: [],
      requireWriteApproval: true,
      saving: false,
      error: null,
    });
  };

  const openEditModal = (record: GrantRecord) => {
    if (effectiveReadonly) return;
    setActionError(null);
    setEditor({
      mode: "edit",
      botId: record.botId,
      permissions: [...record.permissions],
      allowedScopes: [...record.allowedScopes],
      requireWriteApproval: record.requireWriteApproval,
      saving: false,
      error: null,
    });
  };

  const applyEditorPreset = (preset: "ro" | "rw" | "full") => {
    setEditor((prev) => {
      if (!prev) return prev;
      const wanted: StoragePermission[] =
        preset === "ro"
          ? ["list", "read"]
          : preset === "rw"
            ? ["list", "read", "write"]
            : ["list", "read", "write", "delete"];
      const supported = wanted.filter((p) =>
        p === "list"
          ? effectiveCaps.list
          : p === "read"
            ? effectiveCaps.read
            : p === "write"
              ? effectiveCaps.write
              : effectiveCaps.delete,
      );
      return { ...prev, permissions: normalizePermissions(supported), error: null };
    });
  };

  const toggleEditorPermission = (perm: StoragePermission) => {
    setEditor((prev) => {
      if (!prev) return prev;
      const set = new Set(prev.permissions);
      if (set.has(perm)) {
        set.delete(perm);
        if (perm === "list") {
          set.delete("read");
        }
      } else {
        set.add(perm);
        if (perm === "read") {
          set.add("list");
        }
      }
      return { ...prev, permissions: normalizePermissions(Array.from(set)), error: null };
    });
  };

  const handleSaveEditor = async () => {
    if (!api?.patchStorageBotAccess || !editor || effectiveReadonly) return;
    if (!editor.botId) return;
    if (editor.permissions.length === 0) {
      setEditor((prev) => (prev ? { ...prev, error: t("storageAccessSelectAtLeastOnePerm") } : prev));
      return;
    }

    setEditor((prev) => (prev ? { ...prev, saving: true, error: null } : prev));
    try {
      const snap = await api.patchStorageBotAccess(connection.id, editor.botId, {
        permissions: editor.permissions,
        allowedScopes: editor.allowedScopes,
        requireWriteApproval: editor.requireWriteApproval,
      });
      if (snap.capabilities) setEffectiveCaps(snap.capabilities);
      const nextRecords = toGrantRecords(snap.grants);
      if (nextRecords.some((r) => r.botId === editor.botId)) {
        setGrants(nextRecords);
      } else {
        // Fallback merge if a mock/legacy response returned only the patched record
        setGrants((prev) => [
          ...prev.filter((r) => r.botId !== editor.botId),
          {
            botId: editor.botId,
            permissions: editor.permissions,
            allowedScopes: editor.allowedScopes,
            requireWriteApproval: editor.requireWriteApproval,
          },
        ]);
      }
      setEditor(null);
      setFolderPickerOpen(false);
    } catch (err) {
      setEditor((prev) =>
        prev
          ? {
              ...prev,
              saving: false,
              error: err instanceof Error ? err.message : t("storageAccessSaveFailed"),
            }
          : prev,
      );
    }
  };

  const handleRemoveGrant = async (botId: string) => {
    if (!api?.patchStorageBotAccess || effectiveReadonly) return;
    setRemovingBotId(botId);
    setActionError(null);
    try {
      const snap = await api.patchStorageBotAccess(connection.id, botId, {
        permissions: [],
        allowedScopes: [],
        requireWriteApproval: true,
      });
      if (Array.isArray(snap.grants)) {
        setGrants(toGrantRecords(snap.grants));
      } else {
        setGrants((prev) => prev.filter((r) => r.botId !== botId));
      }
    } catch (err) {
      setActionError(err instanceof Error ? err.message : t("storageAccessSaveFailed"));
    } finally {
      setRemovingBotId(null);
    }
  };

  const editorPreset = editor ? presetFor(editor.permissions) : "ro";
  const editorHasWriteOrDelete = Boolean(
    editor && (editor.permissions.includes("write") || editor.permissions.includes("delete")),
  );
  const editorBotName = editor
    ? (botsById.get(editor.botId)?.name ?? t("storageAccessUnknownBot"))
    : "";

  return (
    <div
      className="pt-3 mt-3 border-t border-[var(--border-hairline)] space-y-2.5"
      data-testid={`storage-access-block-${connection.id}`}
    >
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 text-caption font-semibold text-[var(--text-primary)]">
          <Shield className="w-3.5 h-3.5 text-[var(--accent-primary)]" strokeWidth={1.75} />
          <span>{t("storageAccessTitle")}</span>
        </div>
        {effectiveReadonly ? (
          <Badge tone="neutral" size="sm">
            <span className="inline-flex items-center gap-1">
              <Lock className="w-3 h-3" />
              {t("storagePickerReadOnlyBadge")}
            </span>
          </Badge>
        ) : (
          bots.length > 0 && (
            <Button
              size="xs"
              variant="primary"
              disabled={loading || availableBotsToAdd.length === 0}
              title={
                availableBotsToAdd.length === 0 ? t("storageAccessAllBotsGranted") : undefined
              }
              onClick={openAddModal}
              data-testid={`add-storage-grant-${connection.id}`}
            >
              <Plus className="w-3.5 h-3.5" strokeWidth={2} />
              <span>{t("storageAccessAddBtn")}</span>
            </Button>
          )
        )}
      </div>

      <Banner tone="info">{t("storageAccessDefaultDenyBanner")}</Banner>

      {(enterpriseLocked || serverLocked) && (
        <Banner tone="warning">{t("storageAccessEnterpriseLockedHint")}</Banner>
      )}

      {loadError && <Banner tone="danger">{loadError}</Banner>}
      {actionError && <Banner tone="danger">{actionError}</Banner>}

      {loading ? (
        <div className="flex items-center gap-2 py-2 text-caption text-[var(--text-secondary)]">
          <Spinner size={14} />
          <span>{t("storagePickerLoading")}</span>
        </div>
      ) : bots.length === 0 && grants.length === 0 ? (
        <p className="text-caption text-[var(--text-tertiary)]">{t("storageAccessNoBots")}</p>
      ) : grants.length === 0 ? (
        <div
          className="rounded-[var(--radius-md)] border border-dashed border-[var(--border-hairline)] px-3.5 py-4 text-center space-y-1.5 bg-[var(--bg-surface-subtle)]/30"
          data-testid={`storage-grants-empty-${connection.id}`}
        >
          <div className="text-body-sm font-medium text-[var(--text-primary)]">
            {t("storageAccessEmptyTitle")}
          </div>
          <p className="text-caption text-[var(--text-tertiary)] leading-relaxed">
            {t("storageAccessEmptyHint")}
          </p>
        </div>
      ) : (
        <div className="space-y-2">
          {grants.map((record) => {
            const bot = botsById.get(record.botId);
            const botName = bot?.name ?? t("storageAccessUnknownBot");
            const preset = presetFor(record.permissions);
            const hasWriteOrDelete =
              record.permissions.includes("write") || record.permissions.includes("delete");
            const isRemoving = removingBotId === record.botId;

            return (
              <div
                key={record.botId}
                data-testid={`storage-bot-grant-row-${record.botId}`}
                className="rounded-[var(--radius-sm)] border border-[var(--border-hairline)] px-3 py-2.5 space-y-2 bg-[var(--bg-surface-subtle)]/40"
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex items-center gap-2 min-w-0">
                    <span className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                      {botName}
                    </span>
                    <Badge tone={presetTone(preset)} size="sm">
                      {t(presetLabelKey(preset))}
                    </Badge>
                  </div>

                  {!effectiveReadonly && (
                    <div className="flex items-center gap-1 shrink-0">
                      <IconButton
                        size="sm"
                        variant="ghost"
                        label={t("storageAccessEditBtn")}
                        disabled={isRemoving}
                        onClick={() => openEditModal(record)}
                        data-testid={`edit-storage-grant-${record.botId}`}
                      >
                        <Pencil className="w-3.5 h-3.5" strokeWidth={1.75} />
                      </IconButton>
                      <IconButton
                        size="sm"
                        variant="ghost"
                        label={t("storageAccessRemoveBtn")}
                        disabled={isRemoving}
                        onClick={() => void handleRemoveGrant(record.botId)}
                        data-testid={`remove-storage-grant-${record.botId}`}
                      >
                        {isRemoving ? (
                          <Spinner size={12} />
                        ) : (
                          <Trash2 className="w-3.5 h-3.5 text-[var(--status-danger-fg)]" strokeWidth={1.75} />
                        )}
                      </IconButton>
                    </div>
                  )}
                </div>

                {/* Permission chips + approval summary */}
                <div className="flex flex-wrap items-center gap-1.5">
                  {record.permissions.map((perm) => (
                    <span
                      key={perm}
                      className="inline-flex items-center px-2 py-0.5 rounded-full bg-[var(--bg-surface)] border border-[var(--border-hairline)] text-micro text-[var(--text-secondary)]"
                    >
                      {t(permLabelKey(perm))}
                    </span>
                  ))}
                  {hasWriteOrDelete && (
                    <span className="inline-flex items-center px-2 py-0.5 rounded-full bg-[var(--accent-soft)] text-micro text-[var(--text-primary)]">
                      {record.requireWriteApproval
                        ? t("storageAccessApprovalRequiredBadge")
                        : t("storageAccessApprovalAutoBadge")}
                    </span>
                  )}
                </div>

                {/* Allowed directory scopes summary */}
                <div className="flex flex-wrap items-center gap-1.5 text-micro text-[var(--text-tertiary)]">
                  {record.allowedScopes.length === 0 ? (
                    <>
                      <Folder className="w-3 h-3 shrink-0 text-[var(--accent-primary)]" />
                      <span>{t("storageAccessScopeAll")}</span>
                    </>
                  ) : (
                    record.allowedScopes.map((sc, idx) => {
                      const wholeRoot = isWholeRootScope(sc);
                      return (
                        <span
                          key={`${sc.rootId}-${sc.folderId ?? sc.path ?? idx}`}
                          className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
                        >
                          {wholeRoot ? (
                            <HardDrive className="w-3 h-3 shrink-0 text-[var(--accent-primary)]" />
                          ) : (
                            <Folder className="w-3 h-3 shrink-0 text-[var(--accent-primary)]" />
                          )}
                          <span>{formatScopeLabel(sc)}</span>
                          {wholeRoot && (
                            <span className="text-[10px] text-[var(--text-tertiary)]">
                              · {t("storagePickerRootWholeBadge")}
                            </span>
                          )}
                        </span>
                      );
                    })
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Add / Edit Permission Record Modal */}
      <Modal
        open={Boolean(editor)}
        onOpenChange={(nextOpen) => {
          if (!nextOpen && !editor?.saving) {
            setEditor(null);
            setFolderPickerOpen(false);
          }
        }}
        title={
          editor?.mode === "edit"
            ? t("storageAccessModalEditTitle")
            : t("storageAccessModalAddTitle")
        }
        description={
          connection.accountLabel ? `${pluginTitle} · ${connection.accountLabel}` : pluginTitle
        }
        icon={<Shield className="w-4 h-4" strokeWidth={1.75} />}
        size="md"
        closeLabel={t("close")}
        footer={
          editor ? (
            <div className="flex items-center justify-end gap-2 w-full">
              <Button
                size="sm"
                variant="ghost"
                disabled={editor.saving}
                onClick={() => setEditor(null)}
              >
                {t("cancel")}
              </Button>
              <Button
                size="sm"
                variant="primary"
                loading={editor.saving}
                disabled={!editor.botId || editor.permissions.length === 0}
                onClick={() => void handleSaveEditor()}
                data-testid="storage-grant-modal-save"
              >
                {t("storageAccessSaveBtn")}
              </Button>
            </div>
          ) : undefined
        }
      >
        {editor && (
          <div className="space-y-4" data-testid="storage-grant-editor-modal">
            {/* Bot selector */}
            <div className="space-y-1.5">
              <label
                htmlFor={`storage-grant-bot-select-${connection.id}`}
                className="block text-caption font-medium text-[var(--text-primary)]"
              >
                {t("storageAccessSelectBotLabel")}
              </label>
              {editor.mode === "add" ? (
                <select
                  id={`storage-grant-bot-select-${connection.id}`}
                  value={editor.botId}
                  disabled={editor.saving}
                  onChange={(e) =>
                    setEditor((prev) => (prev ? { ...prev, botId: e.target.value, error: null } : prev))
                  }
                  data-testid="storage-grant-bot-select"
                  className="w-full h-9 px-3 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface)] text-body-sm text-[var(--text-primary)] outline-none focus:border-[var(--accent-primary)]"
                >
                  {availableBotsToAdd.map((b) => (
                    <option key={b.id} value={b.id}>
                      {b.name}
                    </option>
                  ))}
                </select>
              ) : (
                <div className="px-3 py-2 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] text-body-sm font-medium text-[var(--text-primary)]">
                  {editorBotName}
                </div>
              )}
            </div>

            {/* Preset quick buttons */}
            <div className="space-y-1.5">
              <div className="text-caption font-medium text-[var(--text-primary)]">
                {t("storageAccessPermissionPresetLabel")}
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                {(
                  [
                    ["ro", "storageAccessPresetReadOnly"],
                    ["rw", "storageAccessPresetReadWrite"],
                    ["full", "storageAccessPresetFull"],
                  ] as const
                ).map(([presetId, labelKey]) => (
                  <Button
                    key={presetId}
                    size="xs"
                    variant={editorPreset === presetId ? "primary" : "secondary"}
                    disabled={editor.saving}
                    onClick={() => applyEditorPreset(presetId)}
                    data-testid={`storage-grant-preset-${presetId}`}
                  >
                    {t(labelKey)}
                  </Button>
                ))}
              </div>
            </div>

            {/* Atomic permissions */}
            <div className="grid grid-cols-2 gap-2 rounded-[var(--radius-sm)] border border-[var(--border-hairline)] p-3 bg-[var(--bg-surface-subtle)]/40 text-caption text-[var(--text-secondary)]">
              {(
                [
                  ["list", "storageAccessPermList", effectiveCaps.list],
                  ["read", "storageAccessPermRead", effectiveCaps.read],
                  ["write", "storageAccessPermWrite", effectiveCaps.write],
                  ["delete", "storageAccessPermDelete", effectiveCaps.delete],
                ] as const
              ).map(([perm, labelKey, supported]) => (
                <label
                  key={perm}
                  className={`inline-flex items-center gap-2 ${
                    !supported ? "opacity-50 cursor-not-allowed" : "cursor-pointer"
                  }`}
                >
                  <input
                    type="checkbox"
                    checked={editor.permissions.includes(perm)}
                    disabled={!supported || editor.saving}
                    onChange={() => toggleEditorPermission(perm)}
                  />
                  <span>{t(labelKey)}</span>
                </label>
              ))}
            </div>

            {/* Allowed folder scopes */}
            <div className="space-y-2">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-caption font-medium text-[var(--text-primary)]">
                  {t("storageAccessScopeLabel")}
                </span>
                {effectiveCaps.scopedDirectoryGrant ? (
                  <Button
                    size="xs"
                    variant="secondary"
                    disabled={connection.status !== "ready" || editor.saving}
                    onClick={() => setFolderPickerOpen(true)}
                    data-testid={`choose-scopes-${editor.botId}`}
                  >
                    {t("storageAccessScopeChooseBtn")}
                  </Button>
                ) : (
                  <span className="text-micro text-[var(--text-tertiary)]">
                    {t("storageAccessScopeUnsupported")}
                  </span>
                )}
              </div>

              {editor.allowedScopes.length === 0 ? (
                <div className="text-caption text-[var(--text-tertiary)]">
                  {t("storageAccessScopeAll")}
                </div>
              ) : (
                <div className="flex flex-wrap gap-1.5">
                  {editor.allowedScopes.map((sc, idx) => {
                    const wholeRoot = isWholeRootScope(sc);
                    return (
                      <span
                        key={`${sc.rootId}-${sc.folderId ?? sc.path ?? idx}`}
                        className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface)] text-micro text-[var(--text-primary)]"
                      >
                        {wholeRoot ? (
                          <HardDrive className="w-3 h-3 text-[var(--accent-primary)]" />
                        ) : (
                          <Folder className="w-3 h-3 text-[var(--accent-primary)]" />
                        )}
                        <span>{formatScopeLabel(sc)}</span>
                        {wholeRoot && (
                          <span className="text-[10px] text-[var(--text-tertiary)]">
                            · {t("storagePickerRootWholeBadge")}
                          </span>
                        )}
                        <button
                          type="button"
                          aria-label={t("cancel")}
                          onClick={() =>
                            setEditor((prev) =>
                              prev
                                ? {
                                    ...prev,
                                    allowedScopes: prev.allowedScopes.filter((_, i) => i !== idx),
                                  }
                                : prev,
                            )
                          }
                          className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
                        >
                          <X className="w-3 h-3" />
                        </button>
                      </span>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Write/Delete approval toggle */}
            {editorHasWriteOrDelete && (
              <div className="flex items-center justify-between gap-2 pt-1 border-t border-[var(--border-hairline)]">
                <span className="text-caption text-[var(--text-secondary)]">
                  {t("storageAccessRequireApproval")}
                </span>
                <Switch
                  ariaLabel={t("storageAccessRequireApproval")}
                  checked={editor.requireWriteApproval}
                  disabled={editor.saving}
                  onCheckedChange={(checked) =>
                    setEditor((prev) => (prev ? { ...prev, requireWriteApproval: checked } : prev))
                  }
                />
              </div>
            )}

            {editor.error && <Banner tone="danger">{editor.error}</Banner>}
          </div>
        )}
      </Modal>

      {editor && folderPickerOpen && (
        <RemoteFilePickerModal
          open={folderPickerOpen}
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setFolderPickerOpen(false);
          }}
          api={api}
          connectionId={connection.id}
          connectionTitle={
            connection.accountLabel ? `${pluginTitle} · ${connection.accountLabel}` : pluginTitle
          }
          capabilities={effectiveCaps}
          locale={locale}
          mode="folders"
          initialScopes={editor.allowedScopes}
          onFoldersConfirmed={(scopes) => {
            setFolderPickerOpen(false);
            setEditor((prev) => (prev ? { ...prev, allowedScopes: scopes } : prev));
          }}
        />
      )}
    </div>
  );
}
