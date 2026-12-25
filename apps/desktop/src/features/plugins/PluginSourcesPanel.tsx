import { useState } from "react";
import { Download, Pencil, Plus, RefreshCw, Trash2 } from "lucide-react";
import { Badge, Button, Switch } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { PluginSourceView } from "../../lib/types";
import { usePluginToast } from "./PluginToast";

export interface SourceCatalogEntry {
  key: string;
  name: string;
  version: string;
  description: string;
  manifest: Record<string, unknown> | null;
  packageUrl: string | null;
}

const text = (v: unknown): string => {
  if (typeof v === "string") return v;
  if (v && typeof v === "object") {
    const o = v as { en?: unknown; zhCn?: unknown };
    if (typeof o.en === "string") return o.en;
  }
  return "";
};

/**
 * Normalizes a refreshed source catalog: a bare array or `{ plugins: [...] }`; each entry may
 * carry an inline `manifest` (installed directly) or a package URL (imported as a draft).
 */
export function catalogEntries(cache: unknown): SourceCatalogEntry[] {
  const rows = Array.isArray(cache)
    ? cache
    : cache && typeof cache === "object" && Array.isArray((cache as { plugins?: unknown }).plugins)
      ? ((cache as { plugins: unknown[] }).plugins)
      : [];
  return rows.flatMap((raw) => {
    if (!raw || typeof raw !== "object") return [];
    const r = raw as Record<string, unknown>;
    const manifest =
      r.manifest && typeof r.manifest === "object" ? (r.manifest as Record<string, unknown>) : null;
    const key = text(r.key) || text(manifest?.key);
    if (!key) return [];
    const packageUrl = text(r.packageUrl) || text(r.package_url) || text(r.url) || null;
    return [
      {
        key,
        name: text(r.name) || text(manifest?.name) || key,
        version: text(r.version) || text(manifest?.version),
        description: text(r.description) || text(manifest?.description),
        manifest,
        packageUrl,
      },
    ];
  });
}

/** "Plugin sources" page (Spec 012.1 requirement 7). */
export function PluginSourcesPanel({
  api,
  locale,
  sources,
  disabled = false,
  onChanged,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  sources: PluginSourceView[];
  disabled?: boolean;
  onChanged: () => Promise<unknown> | void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const { showToast, toastPortal } = usePluginToast(locale);
  const [editing, setEditing] = useState<PluginSourceView | "new" | null>(null);
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [armedDelete, setArmedDelete] = useState<string | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const run = async (id: string, op: () => Promise<void>, success?: string) => {
    setBusy(id);
    setError(null);
    try {
      await op();
      await onChanged();
      if (success) showToast("success", success);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      showToast("danger", message);
    } finally {
      setBusy(null);
    }
  };

  const openEditor = (source: PluginSourceView | "new") => {
    setEditing(source);
    setName(source === "new" ? "" : source.name);
    setUrl(source === "new" ? "" : source.url);
  };

  const formatTime = (iso: string | null) => {
    if (!iso) return t("sourcesNeverSynced");
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : d.toLocaleString(locale);
  };

  return (
    <div className="grid gap-4" data-testid="plugin-sources">
      {toastPortal}
      <div className="flex items-start justify-between gap-3">
        <p className="text-[12px] leading-5 text-[var(--text-secondary)]">{t("sourcesIntro")}</p>
        <Button
          size="sm"
          variant="secondary"
          leftIcon={<Plus strokeWidth={1.75} />}
          disabled={disabled || !api?.createPluginSource}
          onClick={() => openEditor("new")}
        >
          {t("sourcesAdd")}
        </Button>
      </div>

      {editing ? (
        <form
          className="grid gap-2 rounded-[12px] border border-[var(--border-hairline)] p-3"
          data-testid="source-editor"
          onSubmit={(e) => {
            e.preventDefault();
            const input = { name: name.trim() || url.trim(), url: url.trim() };
            if (!input.url) return;
            void run(
              "editor",
              async () => {
                if (editing === "new") await api!.createPluginSource!(input);
                else await api!.updatePluginSource!(editing.id, { ...input, enabled: editing.enabled });
                setEditing(null);
              },
              t("sourcesSaved"),
            );
          }}
        >
          <input
            aria-label={t("sourcesName")}
            className="bs-settings-input"
            placeholder={t("sourcesName")}
            value={name}
            onChange={(e) => setName(e.target.value)}
          />
          <input
            aria-label={t("sourcesUrl")}
            className="bs-settings-input"
            type="url"
            required
            placeholder="https://example.com/botseat-plugins.json"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
          />
          <div className="flex justify-end gap-2">
            <Button size="xs" variant="ghost" onClick={() => setEditing(null)}>
              {t("cancel")}
            </Button>
            <Button size="xs" variant="primary" type="submit" loading={busy === "editor"} disabled={!url.trim()}>
              {t("settingsSaveBtn")}
            </Button>
          </div>
        </form>
      ) : null}

      {error ? (
        <p role="alert" className="text-[12px] text-[var(--status-danger-fg)]">
          {error}
        </p>
      ) : null}

      {sources.length === 0 ? (
        <p className="text-[12px] text-[var(--text-tertiary)]">{t("sourcesEmpty")}</p>
      ) : (
        <ul className="grid gap-2">
          {sources.map((source) => {
            const entries = catalogEntries(source.catalogCache);
            const open = expanded === source.id;
            return (
              <li
                key={source.id}
                className="rounded-[12px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] p-3"
                data-testid="source-row"
              >
                <div className="flex flex-wrap items-center gap-2">
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13px] font-medium text-[var(--text-primary)]">
                      {source.name}
                    </span>
                    <span className="block truncate font-mono text-[11px] text-[var(--text-tertiary)]">
                      {source.url}
                    </span>
                  </span>
                  <Switch
                    checked={source.enabled}
                    ariaLabel={t("sourcesEnabled")}
                    disabled={disabled || busy !== null}
                    onCheckedChange={(checked) =>
                      void run(source.id, async () => {
                        await api!.updatePluginSource!(source.id, {
                          name: source.name,
                          url: source.url,
                          enabled: checked,
                        });
                      })
                    }
                  />
                  <Button
                    size="xs"
                    variant="secondary"
                    leftIcon={<RefreshCw strokeWidth={1.75} />}
                    loading={busy === source.id}
                    disabled={disabled || busy !== null}
                    onClick={() =>
                      void run(
                        source.id,
                        async () => {
                          await api!.refreshPluginSource!(source.id);
                          setExpanded(source.id);
                        },
                        t("sourcesRefreshed"),
                      )
                    }
                  >
                    {t("sourcesRefresh")}
                  </Button>
                  <Button
                    size="xs"
                    variant="ghost"
                    aria-label={t("sourcesEdit")}
                    disabled={disabled}
                    onClick={() => openEditor(source)}
                  >
                    <Pencil className="size-3.5" strokeWidth={1.75} />
                  </Button>
                  <Button
                    size="xs"
                    variant={armedDelete === source.id ? "danger" : "ghost"}
                    aria-label={t("sourcesDelete")}
                    disabled={disabled || busy !== null}
                    onClick={() => {
                      if (armedDelete !== source.id) {
                        setArmedDelete(source.id);
                        return;
                      }
                      setArmedDelete(null);
                      void run(source.id, () => api!.deletePluginSource!(source.id), t("sourcesDeleted"));
                    }}
                  >
                    {armedDelete === source.id ? (
                      t("sourcesConfirmDelete")
                    ) : (
                      <Trash2 className="size-3.5" strokeWidth={1.75} />
                    )}
                  </Button>
                </div>
                <button
                  type="button"
                  className="mt-1.5 text-[11.5px] text-[var(--text-tertiary)] hover:text-[var(--text-secondary)]"
                  onClick={() => setExpanded(open ? null : source.id)}
                >
                  {translateVars(locale, "sourcesSyncLine", {
                    time: formatTime(source.lastSyncedAt),
                    count: entries.length,
                  })}
                </button>
                {open && entries.length > 0 ? (
                  <ul className="mt-2 grid gap-1.5" data-testid="source-entries">
                    {entries.map((entry) => (
                      <li key={entry.key} className="flex items-center gap-2 text-[12px]">
                        <span className="min-w-0 flex-1">
                          <span className="font-medium text-[var(--text-primary)]">{entry.name}</span>
                          {entry.version ? (
                            <Badge tone="neutral" size="sm" className="ml-1.5">
                              {entry.version}
                            </Badge>
                          ) : null}
                          {entry.description ? (
                            <span className="block truncate text-[var(--text-tertiary)]">
                              {entry.description}
                            </span>
                          ) : null}
                        </span>
                        <Button
                          size="xs"
                          variant="secondary"
                          leftIcon={<Download strokeWidth={1.75} />}
                          disabled={disabled || busy !== null || (!entry.manifest && !entry.packageUrl)}
                          onClick={() =>
                            void run(
                              `${source.id}:${entry.key}`,
                              async () => {
                                if (entry.manifest) {
                                  await api!.installPluginManifest!(entry.manifest, source.id);
                                } else if (entry.packageUrl) {
                                  await api!.importPluginUrl!(entry.packageUrl);
                                }
                              },
                              entry.manifest ? t("sourcesInstalled") : t("sourcesImportedDraft"),
                            )
                          }
                        >
                          {entry.manifest ? t("sourcesInstall") : t("sourcesImport")}
                        </Button>
                      </li>
                    ))}
                  </ul>
                ) : null}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
