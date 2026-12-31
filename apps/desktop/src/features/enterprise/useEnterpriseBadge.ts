import { useEffect, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import { createEnterpriseClient } from "./client";
import type { AssetView, DelegationView, HandoverView } from "./types";

/**
 * Count unhandled enterprise collaboration items requiring user attention:
 * - inbound delegations awaiting an accept/reject decision (`pending_acceptance`)
 * - outbound delegations delivered and awaiting acceptance/rework (`delivered`)
 * - incoming bot handovers staged and awaiting activation (`staged`)
 * - template provenance paused pending reauthorization (`policyStatus !== "active"`)
 */
export function countPendingEnterpriseEvents(
  delegations: DelegationView[],
  handovers: HandoverView[],
  provenance: AssetView[],
): number {
  const pendingDelegations = delegations.filter(
    (d) =>
      (d.direction === "inbound" && d.status === "pending_acceptance") ||
      (d.direction === "outbound" && d.status === "delivered"),
  ).length;
  const stagedHandovers = handovers.filter((h) => h.status === "staged").length;
  const pausedProvenance = provenance.filter((p) => p.policyStatus !== "active").length;
  return pendingDelegations + stagedHandovers + pausedProvenance;
}

/**
 * Count of unhandled enterprise collaboration events for the sidebar badge.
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
    if (!client) {
      setCount(0);
      return;
    }
    let cancelled = false;
    const load = () => {
      void Promise.allSettled([
        client.listDelegations(),
        client.incomingHandovers(),
        client.provenance(),
      ]).then(([delegationsRes, handoversRes, provenanceRes]) => {
        if (cancelled) return;
        const anySucceeded =
          delegationsRes.status === "fulfilled" ||
          handoversRes.status === "fulfilled" ||
          provenanceRes.status === "fulfilled";
        if (!anySucceeded) {
          /* Keep the last known count; the panel itself surfaces errors. */
          return;
        }
        setCount(
          countPendingEnterpriseEvents(
            delegationsRes.status === "fulfilled" ? delegationsRes.value : [],
            handoversRes.status === "fulfilled" ? handoversRes.value : [],
            provenanceRes.status === "fulfilled" ? provenanceRes.value : [],
          ),
        );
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
