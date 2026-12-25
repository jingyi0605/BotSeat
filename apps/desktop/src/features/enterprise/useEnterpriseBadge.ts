import { useEffect, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import { createEnterpriseClient } from "./client";

/**
 * Count of inbound delegations waiting for this user's decision.
 * Only queries the server when `enabled` (enterprise space); personal spaces never issue a request.
 */
export function useEnterpriseBadge(api: WorkspaceApi | null, enabled: boolean, refreshSeq: number): number {
  const [count, setCount] = useState(0);
  useEffect(() => {
    if (!api || !enabled) {
      setCount(0);
      return;
    }
    const client = createEnterpriseClient(api);
    if (!client) return;
    let cancelled = false;
    const load = () => {
      client
        .listDelegations("inbound")
        .then((rows) => {
          if (!cancelled) setCount(rows.filter((d) => d.status === "pending_acceptance").length);
        })
        .catch(() => {
          /* Keep the last known count; the panel itself surfaces errors. */
        });
    };
    load();
    window.addEventListener("focus", load);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", load);
    };
  }, [api, enabled, refreshSeq]);
  return enabled ? count : 0;
}
