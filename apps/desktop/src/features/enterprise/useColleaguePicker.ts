import { useEffect, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import { DELEGATION_DIRECTORY, type EnterpriseClient } from "./client";
import type { buildPickerSearch } from "./colleagueSearch";

// Load only on #, keep the index for the open picker, and never persist the roster.
export function useColleaguePicker(
  api: WorkspaceApi | null | undefined,
  client: EnterpriseClient | null,
  target: string | null,
) {
  const [result, setResult] = useState<{
    target: string;
    search: ReturnType<typeof buildPickerSearch> | null;
    directoryPending?: boolean;
    directoryFailed: boolean;
    delegationsFailed: boolean;
  } | null>(null);
  useEffect(() => {
    setResult(null);
    if (!target || !api?.requestJson) return;
    const request = api.requestJson.bind(api);
    const controller = new AbortController();
    let timer: number;
    let initial = true;
    const load = async () => {
      try {
        let directoryPending = true;
        const directory = request<{ members: unknown[] }>(DELEGATION_DIRECTORY, {
          method: "GET", signal: controller.signal,
        }).catch(() => null).finally(() => { directoryPending = false; });
        const [rows, { buildPickerSearch }] = await Promise.all([
          client?.listDelegations(undefined, controller.signal).catch(() => null),
          import("./colleagueSearch"),
        ]);
        // The directory may need several Hub pages. Local tasks can open immediately.
        if (initial && directoryPending && rows?.length && !controller.signal.aborted) {
          setResult({
            target, search: buildPickerSearch([], rows), directoryPending: true,
            directoryFailed: false, delegationsFailed: false,
          });
        }
        const page = await directory;
        if (controller.signal.aborted) return;
        initial = false;
        setResult({
          target,
          search: buildPickerSearch(page?.members ?? [], rows ?? []),
          directoryFailed: !page,
          delegationsFailed: rows === null,
        });
      } catch {
        if (!controller.signal.aborted) {
          setResult({ target, search: null, directoryFailed: true, delegationsFailed: true });
        }
      }
      if (!controller.signal.aborted) timer = window.setTimeout(load, 15_000);
    };
    void load();
    return () => {
      window.clearTimeout(timer);
      controller.abort();
    };
  }, [api, client, target]);
  return target && result?.target === target ? result : null;
}
