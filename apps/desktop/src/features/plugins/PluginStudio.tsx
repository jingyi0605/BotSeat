import { useRef, useState } from "react";
import { FileArchive, FolderOpen, Link2, Plus } from "lucide-react";
import { Badge, Button, Select } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { downloadBlob } from "../../lib/download-blob";
import type { HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type { PluginDraftView } from "../../lib/types";
import { usePluginToast } from "./PluginToast";

export type PluginTemplateMode = "skills" | "remote-mcp" | "packaged-mcp" | "hybrid";

const SKIPPED_PARTS = new Set(["node_modules", ".git", ".DS_Store"]);

/** Minimal valid `plugin.json` for a new plugin of the chosen kind (original `createPluginTemplate`). */
export function createPluginTemplate(mode: PluginTemplateMode, key: string): Record<string, unknown> {
  const skill = {
    slug: "getting-started",
    name: "Getting started",
    description: "Explains when and how to use this plugin.",
    content: "# Getting started\n\nDescribe when the bot should use this plugin and how.\n",
  };
  const remote = {
    id: "main",
    transport: "http",
    auth: "none",
    endpoint: "https://example.com/mcp",
  };
  const packaged = {
    id: "main",
    transport: "stdio",
    auth: "none",
    command: "node",
    args: ["connector/server.js"],
  };
  const base = {
    schemaVersion: 1,
    key,
    version: "0.1.0",
    name: { en: "My plugin" },
    description: { en: "Describe what this plugin lets a bot do." },
  };
  switch (mode) {
    case "skills":
      return { ...base, components: ["skills"], skills: [skill] };
    case "remote-mcp":
      return { ...base, components: ["mcp"], connections: [remote] };
    case "packaged-mcp":
      return { ...base, components: ["mcp"], connections: [packaged] };
    case "hybrid":
      return { ...base, components: ["mcp", "skills"], connections: [packaged], skills: [skill] };
  }
}

/** Relative path inside a picked folder, without the folder name itself. */
export function folderRelativePath(file: File): string {
  const rel = (file as File & { webkitRelativePath?: string }).webkitRelativePath || file.name;
  return rel.split("/").slice(1).join("/") || file.name;
}

export function isSkippedPackagePath(path: string): boolean {
  return path.split("/").some((part) => SKIPPED_PARTS.has(part));
}

const localized = (value: unknown, locale: Locale): string => {
  if (typeof value === "string") return value;
  if (value && typeof value === "object") {
    const v = value as { en?: string; zhCn?: string };
    return (locale === "zh-CN" ? v.zhCn : undefined) ?? v.en ?? "";
  }
  return "";
};

/**
 * "Develop plugins" page (Spec 012.1 requirement 7): load a package (template, ZIP / manifest,
 * folder or URL), review and edit its definition, validate, install for testing, export, delete.
 */
export function PluginStudio({
  api,
  bridge,
  locale,
  drafts,
  disabled = false,
  onChanged,
}: {
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  locale: Locale;
  drafts: PluginDraftView[];
  disabled?: boolean;
  onChanged: () => Promise<unknown> | void;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const { showToast, toastPortal } = usePluginToast(locale);
  const [mode, setMode] = useState<PluginTemplateMode>("skills");
  const [selected, setSelected] = useState<PluginDraftView | null>(null);
  const [text, setText] = useState("");
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [removeArmed, setRemoveArmed] = useState(false);
  const archiveInput = useRef<HTMLInputElement>(null);
  const folderInput = useRef<HTMLInputElement>(null);

  const select = (draft: PluginDraftView | null) => {
    setSelected(draft);
    setText(draft ? JSON.stringify(draft.manifest, null, 2) : "");
    setRemoveArmed(false);
  };

  const run = async (op: () => Promise<void>, success?: string) => {
    setBusy(true);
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
      setBusy(false);
    }
  };

  const loadFiles = async (files: FileList | null, directory: boolean) => {
    if (!files?.length || !api) return;
    const list = Array.from(files);
    await run(async () => {
      if (!directory && list[0]!.name.toLowerCase().endsWith(".zip")) {
        select(await api.importPluginArchive!(new Uint8Array(await list[0]!.arrayBuffer())));
        return;
      }
      if (!directory) {
        select(await api.importPluginFiles!({ "plugin.json": await list[0]!.text() }));
        return;
      }
      // A folder may hold binary assets (icons), so it is zipped as-is rather than sent as text.
      const { default: JSZip } = await import("jszip");
      const zip = new JSZip();
      for (const file of list) {
        const path = folderRelativePath(file);
        if (isSkippedPackagePath(path)) continue;
        zip.file(path, new Uint8Array(await file.arrayBuffer()));
      }
      select(await api.importPluginArchive!(await zip.generateAsync({ type: "uint8array" })));
    }, t("studioLoaded"));
  };

  const manifest = selected?.manifest ?? {};
  const connections = Array.isArray(manifest.connections)
    ? (manifest.connections as Record<string, unknown>[])
    : [];
  const skillsCount = Array.isArray(manifest.skills) ? manifest.skills.length : 0;
  const locked = disabled || busy || !api?.importPluginFiles;

  return (
    <div className="grid gap-5" data-testid="plugin-studio">
      {toastPortal}
      <p className="text-[12px] leading-5 text-[var(--text-secondary)]">{t("studioIntro")}</p>

      <div className="flex flex-wrap items-center gap-2">
        <Select
          aria-label={t("studioPluginType")}
          value={mode}
          onValueChange={(v) => setMode(v as PluginTemplateMode)}
          className="w-[230px]"
          options={[
            { value: "skills", label: t("studioTypeSkills") },
            { value: "remote-mcp", label: t("studioTypeRemoteMcp") },
            { value: "packaged-mcp", label: t("studioTypePackagedMcp") },
            { value: "hybrid", label: t("studioTypeHybrid") },
          ]}
        />
        <Button
          size="sm"
          variant="secondary"
          leftIcon={<Plus strokeWidth={1.75} />}
          disabled={locked}
          onClick={() =>
            void run(async () => {
              const key = `my-plugin-${Date.now().toString(36)}`;
              select(
                await api!.importPluginFiles!({
                  "plugin.json": JSON.stringify(createPluginTemplate(mode, key), null, 2),
                }),
              );
            }, t("studioCreated"))
          }
        >
          {t("studioCreate")}
        </Button>
        <Button
          size="sm"
          variant="secondary"
          leftIcon={<FolderOpen strokeWidth={1.75} />}
          disabled={locked}
          onClick={() => folderInput.current?.click()}
        >
          {t("studioLoadFolder")}
        </Button>
        <Button
          size="sm"
          variant="secondary"
          leftIcon={<FileArchive strokeWidth={1.75} />}
          disabled={locked}
          onClick={() => archiveInput.current?.click()}
        >
          {t("studioImportZip")}
        </Button>
      </div>
      <input
        hidden
        ref={archiveInput}
        type="file"
        accept=".zip,.json"
        data-testid="studio-archive-input"
        onChange={(e) => {
          void loadFiles(e.target.files, false);
          e.target.value = "";
        }}
      />
      <input
        hidden
        ref={folderInput}
        type="file"
        multiple
        data-testid="studio-folder-input"
        {...({ webkitdirectory: "" } as Record<string, string>)}
        onChange={(e) => {
          void loadFiles(e.target.files, true);
          e.target.value = "";
        }}
      />

      <form
        className="flex gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (!url.trim()) return;
          void run(async () => select(await api!.importPluginUrl!(url.trim())), t("studioFetched"));
        }}
      >
        <input
          aria-label={t("studioUrlLabel")}
          className="bs-settings-input min-w-0 flex-1"
          placeholder="https://github.com/owner/plugin/releases/download/v1/plugin.zip"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <Button
          type="submit"
          size="sm"
          variant="secondary"
          leftIcon={<Link2 strokeWidth={1.75} />}
          disabled={locked || !url.trim()}
        >
          {t("studioLoadUrl")}
        </Button>
      </form>

      {error ? (
        <p role="alert" className="text-[12px] text-[var(--status-danger-fg)]">
          {error}
        </p>
      ) : null}

      <div>
        <div className="mb-2 text-[12px] font-medium text-[var(--text-secondary)]">
          {t("studioDrafts")}
        </div>
        {drafts.length === 0 ? (
          <p className="text-[12px] text-[var(--text-tertiary)]">{t("studioNoDrafts")}</p>
        ) : (
          <div className="flex flex-wrap gap-2">
            {drafts.map((draft) => (
              <Button
                key={draft.id}
                size="sm"
                variant={selected?.id === draft.id ? "primary" : "secondary"}
                onClick={() => select(draft)}
              >
                {localized(draft.manifest.name, locale) || draft.pluginKey}
              </Button>
            ))}
          </div>
        )}
      </div>

      {selected ? (
        <div className="grid gap-3" data-testid="studio-selected">
          <div className="rounded-[12px] border border-[var(--border-hairline)] bg-[var(--bg-canvas-elevated)] p-4">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-[14px] font-medium text-[var(--text-primary)]">
                {localized(manifest.name, locale) || selected.pluginKey}
              </span>
              <Badge tone="neutral" size="sm">
                {String(manifest.version ?? "")}
              </Badge>
              <span className="font-mono text-[11px] text-[var(--text-tertiary)]">
                {selected.pluginKey}
              </span>
            </div>
            <p className="mt-1 text-[12px] text-[var(--text-secondary)]">
              {translateVars(locale, "studioCounts", {
                connectors: connections.length,
                skills: skillsCount,
              })}
            </p>
            {connections.map((c) => (
              <p key={String(c.id)} className="mt-1.5 text-[12px] text-[var(--text-secondary)]">
                <strong className="text-[var(--text-primary)]">{String(c.id)}</strong> ·{" "}
                {String(c.transport)} · {String(c.auth)}
              </p>
            ))}
          </div>

          <label className="grid gap-1.5">
            <span className="text-[12px] font-medium text-[var(--text-secondary)]">
              {t("studioDefinition")}
            </span>
            <textarea
              aria-label={t("studioDefinition")}
              spellCheck={false}
              className="bs-textarea min-h-[280px] font-mono text-[11.5px]"
              value={text}
              onChange={(e) => setText(e.target.value)}
            />
            <span className="text-[11.5px] text-[var(--text-tertiary)]">{t("studioDefinitionHelp")}</span>
          </label>

          <div className="flex flex-wrap gap-2">
            <Button
              size="sm"
              variant="primary"
              disabled={disabled || busy}
              onClick={() =>
                void run(async () => {
                  let parsed: Record<string, unknown>;
                  try {
                    parsed = JSON.parse(text) as Record<string, unknown>;
                  } catch (err) {
                    throw new Error(
                      `${t("studioInvalidJson")} ${err instanceof Error ? err.message : ""}`.trim(),
                    );
                  }
                  select(await api!.savePluginDraft!(selected.id, parsed));
                }, t("studioSaved"))
              }
            >
              {t("studioValidateSave")}
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={disabled || busy}
              onClick={() =>
                void run(async () => {
                  await api!.installPluginDraft!(selected.id);
                  select(null);
                }, t("studioInstalled"))
              }
            >
              {t("studioInstall")}
            </Button>
            <Button
              size="sm"
              variant="secondary"
              disabled={disabled || busy}
              onClick={() =>
                void run(async () => {
                  const blob = await api!.exportPluginPackage!(selected.id, true);
                  const path = await downloadBlob(bridge, blob, `${selected.pluginKey}.zip`);
                  if (path) showToast("success", translateVars(locale, "studioExportedTo", { path }));
                }, bridge?.isDesktop ? undefined : t("studioExported"))
              }
            >
              {t("studioExport")}
            </Button>
            <Button
              size="sm"
              variant={removeArmed ? "danger" : "ghost"}
              disabled={disabled || busy}
              onClick={() => {
                if (!removeArmed) {
                  setRemoveArmed(true);
                  return;
                }
                void run(async () => {
                  await api!.deletePluginDraft!(selected.id);
                  select(null);
                }, t("studioDeleted"));
              }}
            >
              {removeArmed ? t("studioConfirmDelete") : t("studioDelete")}
            </Button>
          </div>
        </div>
      ) : null}

      <aside className="border-t border-[var(--border-hairline)] pt-4 text-[12px] leading-5 text-[var(--text-tertiary)]">
        {t("studioContributing")}
      </aside>
    </div>
  );
}
