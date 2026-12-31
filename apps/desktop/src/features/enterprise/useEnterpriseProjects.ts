import { useCallback, useEffect, useMemo, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import { createEnterpriseClient, isParticipatingProjectChat } from "./client";
import type { ProjectSummaryView } from "./types";

/**
 * Loads the current user's enterprise project spaces when inside an enterprise space.
 * Personal spaces and demo adapters stay silent and always return an empty list.
 * When `paused` (Fail-Closed enterprise outage), skips new fetches while preserving already-loaded projects.
 */
export function useEnterpriseProjects(
  api: WorkspaceApi | null,
  enabled: boolean,
  paused: boolean,
  refreshSeq: number,
  sessionToken?: string | null,
) {
  const [projects, setProjects] = useState<ProjectSummaryView[]>([]);
  const [tick, setTick] = useState(0);

  useEffect(() => {
    if (!enabled) {
      setProjects([]);
      return;
    }
    if (!api || paused) {
      return;
    }
    const client = createEnterpriseClient(api, sessionToken);
    if (!client) {
      setProjects([]);
      return;
    }
    let cancelled = false;
    const load = () => {
      client
        .listProjects()
        .then((rows) => {
          if (!cancelled) setProjects(rows);
        })
        .catch(() => {
          /* Keep the last known project list on transient Hub errors. */
        });
    };
    load();
    window.addEventListener("focus", load);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", load);
    };
  }, [api, enabled, paused, refreshSeq, sessionToken, tick]);

  const reload = useCallback(() => setTick((n) => n + 1), []);
  const participatingProjects = useMemo(
    () => (enabled ? projects.filter(isParticipatingProjectChat) : []),
    [enabled, projects],
  );

  return {
    projects: enabled ? projects : [],
    participatingProjects,
    reload,
  };
}
