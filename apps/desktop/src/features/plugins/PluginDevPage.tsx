import { useCallback, useEffect, useState } from "react";
import { Spinner } from "../../components/ui";
import type { WorkspaceApi } from "../../lib/api-client";
import type { HostBridge } from "../../lib/host-bridge";
import type { Locale } from "../../lib/theme";
import type { PluginDraftView, PluginSourceView } from "../../lib/types";
import { PluginSourcesPanel } from "./PluginSourcesPanel";
import { PluginStudio } from "./PluginStudio";

/**
 * Loads drafts and sources from `/plugin-management` and renders the "Develop plugins" or
 * "Plugin sources" page (Spec 012.1 requirement 7). `onCatalogChanged` lets the plugin center
 * refresh its installed list after an install from a draft or source.
 */
export function PluginDevPage({
  kind,
  api,
  bridge,
  locale,
  disabled,
  onCatalogChanged,
}: {
  kind: "develop" | "sources";
  api: WorkspaceApi | null;
  bridge?: HostBridge;
  locale: Locale;
  disabled?: boolean;
  onCatalogChanged?: () => Promise<unknown> | void;
}) {
  const [drafts, setDrafts] = useState<PluginDraftView[] | null>(null);
  const [sources, setSources] = useState<PluginSourceView[] | null>(null);

  const load = useCallback(async () => {
    if (!api?.getPluginManagement) {
      setDrafts([]);
      setSources([]);
      return;
    }
    const mgmt = await api.getPluginManagement();
    setDrafts(mgmt.drafts ?? []);
    setSources(mgmt.sources ?? []);
  }, [api]);

  useEffect(() => {
    void load().catch(() => {
      setDrafts([]);
      setSources([]);
    });
  }, [load]);

  const changed = useCallback(async () => {
    await load();
    await onCatalogChanged?.();
  }, [load, onCatalogChanged]);

  if (drafts === null || sources === null) {
    return (
      <div className="flex justify-center p-8">
        <Spinner />
      </div>
    );
  }
  return kind === "develop" ? (
    <PluginStudio
      api={api}
      bridge={bridge}
      locale={locale}
      drafts={drafts}
      disabled={disabled}
      onChanged={changed}
    />
  ) : (
    <PluginSourcesPanel
      api={api}
      locale={locale}
      sources={sources}
      disabled={disabled}
      onChanged={changed}
    />
  );
}
