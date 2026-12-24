import { useCallback, useEffect, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import { groupGoals } from "./goal-model";
import { needsAttention } from "./PluginActivity";

type Counts = { goals: number; plugins: number };

export function useGoalBadge(
  api: WorkspaceApi | null,
  scope: string | undefined,
  viewingGoals: boolean,
  refreshSeq: number,
) {
  const [snapshot, setSnapshot] = useState<Counts & { api: WorkspaceApi; scope: string }>();
  const update = useCallback((counts: Partial<Counts>) => {
    if (!api || !scope) return;
    setSnapshot((prev) => {
      const current = prev?.api === api && prev.scope === scope ? prev : undefined;
      const goals = counts.goals ?? current?.goals ?? 0;
      const plugins = counts.plugins ?? current?.plugins ?? 0;
      if (current?.goals === goals && current.plugins === plugins) return current;
      return { api, scope, goals, plugins };
    });
  }, [api, scope]);

  // The mounted Goals page supplies its own unfiltered counts, including local writes.
  useEffect(() => {
    if (!api || !scope || viewingGoals) return;
    let generation = 0;
    let midnight: ReturnType<typeof setTimeout>;
    function refresh() {
      if (!api) return;
      const request = ++generation;
      void api.listOutcomes().then((rows) => {
        if (generation === request) update({ goals: groupGoals(rows, new Date()).goalNeedsMe.length });
      }).catch(() => { /* Retain the last known count until the next refresh. */ });
      void api.listPluginWork?.().then((items) => {
        if (generation === request) update({ plugins: items.filter(needsAttention).length });
      }).catch(() => { /* Plugin availability is independent of goal status. */ });

      // A to-do can become due without a server event.
      clearTimeout(midnight);
      const nextDay = new Date();
      nextDay.setHours(24, 0, 0, 0);
      midnight = setTimeout(refresh, nextDay.getTime() - Date.now());
    }
    refresh();
    window.addEventListener("focus", refresh);
    window.addEventListener("online", refresh);
    return () => {
      generation++;
      clearTimeout(midnight);
      window.removeEventListener("focus", refresh);
      window.removeEventListener("online", refresh);
    };
  }, [api, scope, viewingGoals, refreshSeq, update]);

  const count = snapshot?.api === api && snapshot.scope === scope
    ? snapshot.goals + snapshot.plugins : 0;
  return { count, update };
}
