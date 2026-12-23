import { useCallback, useEffect, useState } from "react";
import { Folder, Lock, Shield, X } from "lucide-react";
import { Badge, Banner, Button, Spinner, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  BotSummary,
  PluginConnection,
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

interface BotGrantDraft {
  permissions: StoragePermission[];
  allowedScopes: StorageScope[];
  requireWriteApproval: boolean;
  dirty: boolean;
  saving: boolean;
  saved: boolean;
  error: string | null;
}

const DEFAULT_DRAFT: BotGrantDraft = {
  permissions: [],
  allowedScopes: [],
  requireWriteApproval: true,
  dirty: false,
  saving: false,
  saved: false,
  error: null,
};

function normalizePermissions(perms: StoragePermission[]): StoragePermission[] {
  const set = new Set<StoragePermission>(perms);
  if (set.has("read")) {
    set.add("list");
  }
  const order: StoragePermission[] = ["list", "read", "write", "delete"];
  return order.filter((p) => set.has(p));
}

function presetFor(perms: StoragePermission[]): "deny" | "ro" | "rw" | "full" | "custom" {
  const s = new Set(perms);
  if (s.size === 0) return "deny";
  if (s.size === 2 && s.has("list") && s.has("read")) return "ro";
  if (s.size === 3 && s.has("list") && s.has("read") && s.has("write")) return "rw";
  if (s.size === 4) return "full";
  return "custom";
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
  const [serverLocked, setServerLocked] = useState(false);
  const [effectiveCaps, setEffectiveCaps] = useState<StorageCapabilities>(capabilities);
  const [drafts, setDrafts] = useState<Record<string, BotGrantDraft>>({});
  const [folderPickerBotId, setFolderPickerBotId] = useState<string | null>(null);

  const effectiveReadonly = readonly || enterpriseLocked || serverLocked;

  const loadGrants = useCallback(async () => {
    if (!api?.getStorageBotAccess) return;
    setLoading(true);
    setLoadError(null);
    try {
      const snap = await api.getStorageBotAccess(connection.id);
      if (snap.capabilities) setEffectiveCaps(snap.capabilities);
      setServerLocked(Boolean(snap.enterpriseLocked));
      const next: Record<string, BotGrantDraft> = {};
      for (const g of snap.grants ?? []) {
        next[g.botId] = {
          permissions: normalizePermissions(g.permissions ?? []),
          allowedScopes: Array.isArray(g.allowedScopes) ? g.allowedScopes : [],
          requireWriteApproval: g.requireWriteApproval !== false,
          dirty: false,
          saving: false,
          saved: false,
          error: null,
        };
      }
      setDrafts(next);
    } catch (err) {
      setLoadError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [api, connection.id]);

  useEffect(() => {
    void loadGrants();
  }, [loadGrants, connection.status]);

  const updateBotDraft = useCallback(
    (botId: string, updater: (prev: BotGrantDraft) => BotGrantDraft) => {
      setDrafts((prev) => {
        const current = prev[botId] ?? DEFAULT_DRAFT;
        return { ...prev, [botId]: { ...updater(current), dirty: true, saved: false, error: null } };
      });
    },
    [],
  );

  const applyPreset = (botId: string, preset: "deny" | "ro" | "rw" | "full") => {
    if (effectiveReadonly) return;
    const perms: StoragePermission[] =
      preset === "deny"
        ? []
        : preset === "ro"
          ? ["list", "read"]
          : preset === "rw"
            ? ["list", "read", "write"]
            : ["list", "read", "write", "delete"];
    updateBotDraft(botId, (d) => ({ ...d, permissions: perms }));
  };

  const togglePermission = (botId: string, perm: StoragePermission) => {
    if (effectiveReadonly) return;
    updateBotDraft(botId, (d) => {
      const set = new Set(d.permissions);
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
      return { ...d, permissions: normalizePermissions(Array.from(set)) };
    });
  };

  const saveBotGrant = async (botId: string) => {
    if (!api?.patchStorageBotAccess || effectiveReadonly) return;
    const draft = drafts[botId] ?? DEFAULT_DRAFT;
    setDrafts((prev) => ({
      ...prev,
      [botId]: { ...draft, saving: true, error: null, saved: false },
    }));
    try {
      const snap = await api.patchStorageBotAccess(connection.id, botId, {
        permissions: draft.permissions,
        allowedScopes: draft.allowedScopes,
        requireWriteApproval: draft.requireWriteApproval,
      });
      const updated = (snap.grants ?? []).find((g) => g.botId === botId);
      setDrafts((prev) => ({
        ...prev,
        [botId]: updated
          ? {
              permissions: normalizePermissions(updated.permissions),
              allowedScopes: updated.allowedScopes ?? [],
              requireWriteApproval: updated.requireWriteApproval !== false,
              dirty: false,
              saving: false,
              saved: true,
              error: null,
            }
          : {
              ...DEFAULT_DRAFT,
              saved: true,
            },
      }));
    } catch (err) {
      setDrafts((prev) => ({
        ...prev,
        [botId]: {
          ...draft,
          saving: false,
          saved: false,
          error: err instanceof Error ? err.message : t("storageAccessSaveFailed"),
        },
      }));
    }
  };

  const folderPickerDraft = folderPickerBotId ? drafts[folderPickerBotId] ?? DEFAULT_DRAFT : null;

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
        {effectiveReadonly && (
          <Badge tone="neutral" size="sm">
            <span className="inline-flex items-center gap-1">
              <Lock className="w-3 h-3" />
              {t("storagePickerReadOnlyBadge")}
            </span>
          </Badge>
        )}
      </div>

      <Banner tone="info">{t("storageAccessDefaultDenyBanner")}</Banner>

      {(enterpriseLocked || serverLocked) && (
        <Banner tone="warning">{t("storageAccessEnterpriseLockedHint")}</Banner>
      )}

      {loadError && <Banner tone="danger">{loadError}</Banner>}

      {loading ? (
        <div className="flex items-center gap-2 py-2 text-caption text-[var(--text-secondary)]">
          <Spinner size={14} />
          <span>{t("storagePickerLoading")}</span>
        </div>
      ) : bots.length === 0 ? (
        <p className="text-caption text-[var(--text-tertiary)]">{t("storageAccessNoBots")}</p>
      ) : (
        <div className="space-y-2">
          {bots.map((bot) => {
            const draft = drafts[bot.id] ?? DEFAULT_DRAFT;
            const currentPreset = presetFor(draft.permissions);
            const hasWriteOrDelete =
              draft.permissions.includes("write") || draft.permissions.includes("delete");
            return (
              <div
                key={bot.id}
                data-testid={`storage-bot-grant-row-${bot.id}`}
                className="rounded-[var(--radius-sm)] border border-[var(--border-hairline)] p-2.5 space-y-2 bg-[var(--bg-surface-subtle)]/40"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="min-w-0">
                    <div className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                      {bot.name}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-1">
                    {(
                      [
                        ["deny", "storageAccessPresetDeny"],
                        ["ro", "storageAccessPresetReadOnly"],
                        ["rw", "storageAccessPresetReadWrite"],
                        ["full", "storageAccessPresetFull"],
                      ] as const
                    ).map(([presetId, labelKey]) => (
                      <Button
                        key={presetId}
                        size="xs"
                        variant={currentPreset === presetId ? "primary" : "ghost"}
                        disabled={effectiveReadonly || draft.saving}
                        onClick={() => applyPreset(bot.id, presetId)}
                      >
                        {t(labelKey)}
                      </Button>
                    ))}
                  </div>
                </div>

                {/* Atomic permissions */}
                <div className="flex flex-wrap items-center gap-3 text-caption text-[var(--text-secondary)]">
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
                      className={`inline-flex items-center gap-1.5 ${
                        effectiveReadonly || !supported ? "opacity-50 cursor-not-allowed" : "cursor-pointer"
                      }`}
                    >
                      <input
                        type="checkbox"
                        checked={draft.permissions.includes(perm)}
                        disabled={effectiveReadonly || !supported || draft.saving}
                        onChange={() => togglePermission(bot.id, perm)}
                      />
                      <span>{t(labelKey)}</span>
                    </label>
                  ))}
                </div>

                {/* Allowed scopes */}
                {draft.permissions.length > 0 && (
                  <div className="space-y-1.5">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <span className="text-caption text-[var(--text-secondary)]">
                        {t("storageAccessScopeLabel")}
                      </span>
                      {effectiveCaps.scopedDirectoryGrant ? (
                        <Button
                          size="xs"
                          variant="secondary"
                          disabled={effectiveReadonly || connection.status !== "ready" || draft.saving}
                          onClick={() => setFolderPickerBotId(bot.id)}
                          data-testid={`choose-scopes-${bot.id}`}
                        >
                          {t("storageAccessScopeChooseBtn")}
                        </Button>
                      ) : (
                        <span className="text-micro text-[var(--text-tertiary)]">
                          {t("storageAccessScopeUnsupported")}
                        </span>
                      )}
                    </div>

                    {draft.allowedScopes.length === 0 ? (
                      <div className="text-micro text-[var(--text-tertiary)]">
                        {t("storageAccessScopeAll")}
                      </div>
                    ) : (
                      <div className="flex flex-wrap gap-1">
                        {draft.allowedScopes.map((sc, idx) => (
                          <span
                            key={`${sc.rootId}-${sc.folderId ?? sc.path ?? idx}`}
                            className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[var(--border-hairline)] bg-[var(--bg-surface)] text-micro text-[var(--text-primary)]"
                          >
                            <Folder className="w-3 h-3 text-[var(--accent-primary)]" />
                            <span>
                              {sc.rootId !== "root" ? `${sc.rootId}:` : ""}
                              {sc.label || sc.path || sc.folderId || "/"}
                            </span>
                            {!effectiveReadonly && (
                              <button
                                type="button"
                                aria-label={t("cancel")}
                                onClick={() =>
                                  updateBotDraft(bot.id, (d) => ({
                                    ...d,
                                    allowedScopes: d.allowedScopes.filter((_, i) => i !== idx),
                                  }))
                                }
                                className="text-[var(--text-tertiary)] hover:text-[var(--text-primary)] cursor-pointer"
                              >
                                <X className="w-3 h-3" />
                              </button>
                            )}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                )}

                {/* Write/Delete approval toggle */}
                {hasWriteOrDelete && (
                  <div className="flex items-center justify-between gap-2 pt-0.5">
                    <span className="text-caption text-[var(--text-secondary)]">
                      {t("storageAccessRequireApproval")}
                    </span>
                    <Switch
                      ariaLabel={t("storageAccessRequireApproval")}
                      checked={draft.requireWriteApproval}
                      disabled={effectiveReadonly || draft.saving}
                      onCheckedChange={(checked) =>
                        updateBotDraft(bot.id, (d) => ({ ...d, requireWriteApproval: checked }))
                      }
                    />
                  </div>
                )}

                {/* Save footer */}
                <div className="flex items-center justify-between gap-2 pt-1">
                  <div className="text-micro">
                    {draft.error && (
                      <span className="text-[var(--status-danger-fg)]">{draft.error}</span>
                    )}
                    {!draft.error && draft.saved && (
                      <span className="text-[var(--status-success-fg)]">
                        {t("storageAccessSaved")}
                      </span>
                    )}
                  </div>
                  {!effectiveReadonly && (
                    <Button
                      size="xs"
                      variant={draft.dirty ? "primary" : "secondary"}
                      loading={draft.saving}
                      disabled={!draft.dirty}
                      onClick={() => void saveBotGrant(bot.id)}
                      data-testid={`save-storage-grant-${bot.id}`}
                    >
                      {t("storageAccessSaveBtn")}
                    </Button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {folderPickerBotId && folderPickerDraft && (
        <RemoteFilePickerModal
          open={Boolean(folderPickerBotId)}
          onOpenChange={(nextOpen) => {
            if (!nextOpen) setFolderPickerBotId(null);
          }}
          api={api}
          connectionId={connection.id}
          connectionTitle={
            connection.accountLabel ? `${pluginTitle} · ${connection.accountLabel}` : pluginTitle
          }
          capabilities={effectiveCaps}
          locale={locale}
          mode="folders"
          initialScopes={folderPickerDraft.allowedScopes}
          onFoldersConfirmed={(scopes) => {
            const targetId = folderPickerBotId;
            setFolderPickerBotId(null);
            if (targetId) {
              updateBotDraft(targetId, (d) => ({ ...d, allowedScopes: scopes }));
            }
          }}
        />
      )}
    </div>
  );
}
