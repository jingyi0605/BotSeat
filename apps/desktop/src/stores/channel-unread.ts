import { useCallback, useEffect, useRef, useState } from "react";
import type { WorkspaceApi } from "../lib/api-client";
import type { ChannelUnread } from "../lib/types";

type UnreadMap = Record<string, ChannelUnread>;

// Events invalidate the snapshot. Serialize requests so a slow response can never
// restore a badge after a more recent read, even during a burst of replies.
export function useChannelUnread(api: WorkspaceApi | null, scope?: string) {
  const [snapshot, setSnapshot] = useState<{ scope: string; channels: UnreadMap } | null>(null);
  const refreshRef = useRef<(() => void) | null>(null);
  const refreshUnread = useCallback(() => refreshRef.current?.(), []);

  useEffect(() => {
    setSnapshot(null);
    if (!scope || !api?.getChannelUnread) return;
    const load = api.getChannelUnread.bind(api);
    let cancelled = false;
    let pending = false;
    let queued = false;
    let retry: ReturnType<typeof setTimeout> | undefined;

    const refresh = async () => {
      if (cancelled) return;
      if (pending) {
        queued = true;
        return;
      }
      pending = true;
      clearTimeout(retry);
      try {
        const channels = await load();
        if (cancelled) return;
        if (channels === undefined) {
          // Older servers return only the mobile notification feed.
          refreshRef.current = null;
          return;
        }
        setSnapshot({ scope, channels });
      } catch {
        if (!cancelled) retry = setTimeout(refresh, 5000);
      } finally {
        pending = false;
        if (queued && !cancelled) {
          queued = false;
          refreshRef.current?.();
        }
      }
    };

    refreshRef.current = refresh;
    return () => {
      cancelled = true;
      clearTimeout(retry);
      refreshRef.current = null;
    };
  }, [api, scope]);

  return { channels: snapshot?.scope === scope ? snapshot?.channels : undefined, refreshUnread };
}
