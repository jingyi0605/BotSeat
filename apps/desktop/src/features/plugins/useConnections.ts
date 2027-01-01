import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import type {
  PluginConnection,
  PluginConnectorSummary,
  PluginDeviceLinkState,
  PluginManifestSummary,
  PluginSetupField,
} from "../../lib/types";

export interface UseConnectionsOptions {
  api: WorkspaceApi | null;
  pluginKey: string;
  /** Polling only runs while active (detail panel open and plugin installed). */
  active: boolean;
  /** Called when connection status or list changes so parent badges can refresh. */
  onChanged?: () => void;
}

export interface MergeConnectionOptions {
  /**
   * When true (e.g. after saving configuration), replace `values` and `secretsConfigured`
   * wholesale so clearing all fields or the last secret is reflected immediately.
   * When false/omitted (e.g. connect/disconnect/restart), retain existing values/secret masks
   * if the endpoint returns empty objects.
   */
  replaceConfig?: boolean;
}

export type DeviceLinkNoticeKind = "ready" | "expired";

export interface UseConnectionsResult {
  manifest: PluginManifestSummary | null;
  primaryConnector: PluginConnectorSummary | null;
  setupFields: PluginSetupField[];
  setupInstructions: string | null;
  isZeroConfig: boolean;
  isSkillsOnly: boolean;
  connections: PluginConnection[];
  /** Plugin key whose connections were most recently loaded cleanly (null while loading or errored). */
  syncedPluginKey: string | null;
  loading: boolean;
  error: string | null;
  busyById: Record<string, boolean>;
  deviceLinkNotices: Record<string, DeviceLinkNoticeKind>;
  clearDeviceLinkNotice: (connectionId: string) => void;
  refresh: () => Promise<void>;
  /** Serialize mutations per connection ID so rapid clicks never race. */
  run: <T>(connectionId: string, action: () => Promise<T>) => Promise<T>;
  mergeConnection: (updated: PluginConnection, options?: MergeConnectionOptions) => void;
  removeConnection: (connectionId: string) => void;
}

const POLL_INTERVAL_MS = 2000;

function deviceLinkEqual(
  a: PluginDeviceLinkState | null | undefined,
  b: PluginDeviceLinkState | null | undefined,
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.sessionId === b.sessionId &&
    a.status === b.status &&
    a.challengeGeneration === b.challengeGeneration &&
    a.qrCodeDataUrl === b.qrCodeDataUrl &&
    a.pairingUrl === b.pairingUrl &&
    a.expiresAt === b.expiresAt &&
    a.instructions === b.instructions
  );
}

/**
 * Loads manifest + connections + masked configurations for a single installed plugin,
 * runs ONE unified 2-second timer covering both active QR `device-link/poll` sessions and
 * merged batch `/status` polling for remaining `needs_auth` connections, preserves unchanged
 * connection object references across ticks, and serializes operations per connection ID.
 */
export function useConnections({
  api,
  pluginKey,
  active,
  onChanged,
}: UseConnectionsOptions): UseConnectionsResult {
  const [manifest, setManifest] = useState<PluginManifestSummary | null>(null);
  const [connections, setConnections] = useState<PluginConnection[]>([]);
  const [syncedPluginKey, setSyncedPluginKey] = useState<string | null>(null);
  const [loading, setLoading] = useState<boolean>(active);
  const [error, setError] = useState<string | null>(null);
  const [busyCounts, setBusyCounts] = useState<Record<string, number>>({});
  const [deviceLinkNotices, setDeviceLinkNotices] = useState<
    Record<string, DeviceLinkNoticeKind>
  >({});

  const mountedRef = useRef(true);
  const onChangedRef = useRef(onChanged);
  onChangedRef.current = onChanged;

  // Per-connection FIFO promise chain for strict operation serialization (NFR 2.2)
  const queuesRef = useRef<Map<string, Promise<unknown>>>(new Map());
  const pollInFlightRef = useRef(false);
  const autoRotatedExpiredRef = useRef<Set<string>>(new Set());
  const connectionsRef = useRef<PluginConnection[]>([]);
  connectionsRef.current = connections;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const clearDeviceLinkNotice = useCallback((connectionId: string) => {
    setDeviceLinkNotices((prev) => {
      if (!(connectionId in prev)) return prev;
      const copy = { ...prev };
      delete copy[connectionId];
      return copy;
    });
  }, []);

  const refresh = useCallback(async () => {
    if (!api?.getPluginManagement || !active) {
      if (mountedRef.current) setLoading(false);
      return;
    }
    if (mountedRef.current) {
      setError(null);
    }
    try {
      const mgmt = await api.getPluginManagement();
      const inst = mgmt.installations.find((i) => i.pluginKey === pluginKey) ?? null;
      const ownConns = mgmt.connections.filter((c) => c.pluginKey === pluginKey);

      const hydrated = await Promise.all(
        ownConns.map(async (conn) => {
          if (!api.getPluginConnectionConfiguration) return conn;
          try {
            const cfg = await api.getPluginConnectionConfiguration(conn.id);
            return {
              ...conn,
              accountLabel: cfg.accountLabel || conn.accountLabel,
              status: cfg.status || conn.status,
              values: cfg.values,
              secretsConfigured: cfg.secretsConfigured,
              instructions: cfg.instructions ?? conn.instructions ?? null,
              oauthCallbackMode: cfg.oauthCallbackMode ?? conn.oauthCallbackMode,
              resolvedOAuthCallbackMode:
                cfg.resolvedOAuthCallbackMode ?? conn.resolvedOAuthCallbackMode,
              oauthLoopbackPort: cfg.oauthLoopbackPort ?? conn.oauthLoopbackPort,
              manualCallbackUrl: cfg.manualCallbackUrl ?? conn.manualCallbackUrl,
              callbackUrl: cfg.callbackUrl ?? conn.callbackUrl,
              supportsWorkWebhook: cfg.supportsWorkWebhook ?? conn.supportsWorkWebhook,
              webhookPath: cfg.webhookPath ?? conn.webhookPath ?? null,
              webhookUrl: cfg.webhookUrl ?? conn.webhookUrl ?? null,
              webhookReceivedAt: cfg.webhookReceivedAt ?? conn.webhookReceivedAt ?? null,
            };
          } catch {
            // Keep management snapshot on individual configuration failure
            return conn;
          }
        }),
      );

      if (!mountedRef.current) return;
      setManifest(inst?.manifest ?? null);
      setConnections(hydrated);
      setSyncedPluginKey(pluginKey);
      setLoading(false);
      setError(null);
    } catch (err) {
      if (!mountedRef.current) return;
      setSyncedPluginKey(null);
      setLoading(false);
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [api, pluginKey, active]);

  useEffect(() => {
    if (!active) {
      setSyncedPluginKey(null);
      setLoading(false);
      return;
    }
    setSyncedPluginKey(null);
    setLoading(true);
    setDeviceLinkNotices({});
    autoRotatedExpiredRef.current.clear();
    void refresh();
  }, [active, pluginKey, refresh]);

  const shouldPoll = useMemo(
    () =>
      connections.some((c) => c.status === "needs_auth" || Boolean(c.deviceLink?.sessionId)),
    [connections],
  );

  // Single unified 2-second poll timer for both QR device-link sessions and batch `/status`
  // (Req 2.5, Req 3.1-3.3, NFR 1.2)
  useEffect(() => {
    if (!active || !shouldPoll) {
      return;
    }
    if (!api?.getPluginConnectionStatuses && !api?.pollPluginDeviceLink) {
      return;
    }

    const tick = async () => {
      if (pollInFlightRef.current || !mountedRef.current) return;
      const current = connectionsRef.current;
      const qrConns = current.filter((c) => Boolean(c.deviceLink?.sessionId));
      const qrIds = new Set(qrConns.map((c) => c.id));
      const needsStatusPoll = current.some(
        (c) => c.status === "needs_auth" && !qrIds.has(c.id),
      );
      const statusIds = needsStatusPoll
        ? current.filter((c) => !qrIds.has(c.id)).map((c) => c.id)
        : [];

      if (qrConns.length === 0 && statusIds.length === 0) return;

      pollInFlightRef.current = true;
      try {
        const qrUpdates = new Map<
          string,
          {
            status?: PluginConnection["status"];
            deviceLink: PluginDeviceLinkState | null;
            lastError?: string | null;
            notice?: DeviceLinkNoticeKind;
          }
        >();

        if (api.pollPluginDeviceLink && qrConns.length > 0) {
          await Promise.all(
            qrConns.map(async (conn) => {
              const sid = conn.deviceLink?.sessionId;
              if (!sid) return;
              try {
                const res = await api.pollPluginDeviceLink!(conn.id, {
                  action: "poll",
                  sessionId: sid,
                });
                if (!mountedRef.current) return;

                if (res.status === "ready") {
                  autoRotatedExpiredRef.current.delete(conn.id);
                  qrUpdates.set(conn.id, {
                    status: "ready",
                    deviceLink: null,
                    lastError: null,
                    notice: "ready",
                  });
                } else if (res.status === "expired") {
                  if (!autoRotatedExpiredRef.current.has(conn.id)) {
                    autoRotatedExpiredRef.current.add(conn.id);
                    const restarted = await api.pollPluginDeviceLink!(conn.id, {
                      action: "start",
                    });
                    if (!mountedRef.current) return;
                    if (restarted.status === "ready") {
                      autoRotatedExpiredRef.current.delete(conn.id);
                      qrUpdates.set(conn.id, {
                        status: "ready",
                        deviceLink: null,
                        lastError: null,
                        notice: "ready",
                      });
                    } else if (restarted.deviceLink) {
                      qrUpdates.set(conn.id, {
                        status: "needs_auth",
                        deviceLink: restarted.deviceLink,
                        notice: "expired",
                      });
                    } else {
                      qrUpdates.set(conn.id, {
                        status: "disconnected",
                        deviceLink: null,
                        notice: "expired",
                      });
                    }
                  } else {
                    autoRotatedExpiredRef.current.delete(conn.id);
                    qrUpdates.set(conn.id, {
                      status: "disconnected",
                      deviceLink: null,
                      notice: "expired",
                    });
                  }
                } else if (res.deviceLink) {
                  autoRotatedExpiredRef.current.delete(conn.id);
                  qrUpdates.set(conn.id, {
                    deviceLink: res.deviceLink,
                  });
                }
              } catch {
                // Ignore transient QR poll error; next tick retries
              }
            }),
          );
        }

        const statusById = new Map<
          string,
          {
            status: PluginConnection["status"];
            lastError: string | null;
            deviceLink: PluginDeviceLinkState | null;
          }
        >();
        if (api.getPluginConnectionStatuses && statusIds.length > 0) {
          try {
            const statuses = await api.getPluginConnectionStatuses(statusIds);
            for (const s of statuses) {
              statusById.set(s.id, {
                status: s.status,
                lastError: s.lastError,
                deviceLink: s.deviceLink,
              });
            }
          } catch {
            // Ignore transient status poll error; next tick retries
          }
        }

        if (!mountedRef.current) return;

        // Compute status transitions synchronously against the latest connections snapshot
        // before calling `setConnections` (React 18/19 batches updater functions asynchronously,
        // so mutating a flag inside `setConnections(prev => ...)` would still read `false` below).
        const latestConnections = connectionsRef.current;
        let anyStatusChanged = false;
        const qrReadyIds: string[] = [];
        for (const conn of latestConnections) {
          const qrUpd = qrUpdates.get(conn.id);
          if (qrUpd) {
            const nextStatus = qrUpd.status ?? conn.status;
            const nextLastError =
              qrUpd.lastError !== undefined ? qrUpd.lastError : conn.lastError;
            if (nextStatus !== conn.status || nextLastError !== conn.lastError) {
              anyStatusChanged = true;
            }
            if (nextStatus === "ready" && conn.status !== "ready") {
              qrReadyIds.push(conn.id);
            }
            continue;
          }

          const stUpd = statusById.get(conn.id);
          if (stUpd && (stUpd.status !== conn.status || stUpd.lastError !== conn.lastError)) {
            anyStatusChanged = true;
          }
        }

        const nextNotices: Record<string, DeviceLinkNoticeKind> = {};
        for (const [cid, upd] of qrUpdates) {
          if (upd.notice) nextNotices[cid] = upd.notice;
        }
        const readyIdsFromStatus = [...statusById.entries()]
          .filter(([, s]) => s.status === "ready")
          .map(([cid]) => cid);
        if (Object.keys(nextNotices).length > 0 || readyIdsFromStatus.length > 0) {
          setDeviceLinkNotices((prev) => {
            const next = { ...prev, ...nextNotices };
            for (const cid of readyIdsFromStatus) {
              if (next[cid] === "expired") {
                delete next[cid];
              }
            }
            return next;
          });
        }

        setConnections((prev) => {
          let mutated = false;
          const nextList = prev.map((conn) => {
            const qrUpd = qrUpdates.get(conn.id);
            if (qrUpd) {
              const nextStatus = qrUpd.status ?? conn.status;
              const nextLastError =
                qrUpd.lastError !== undefined ? qrUpd.lastError : conn.lastError;
              const nextDl = qrUpd.deviceLink;
              if (
                nextStatus === conn.status &&
                nextLastError === conn.lastError &&
                deviceLinkEqual(conn.deviceLink, nextDl)
              ) {
                return conn;
              }
              mutated = true;
              return {
                ...conn,
                status: nextStatus,
                lastError: nextLastError,
                deviceLink: nextDl,
              };
            }

            const stUpd = statusById.get(conn.id);
            if (stUpd) {
              const nextDl =
                stUpd.deviceLink ?? (stUpd.status === "needs_auth" ? conn.deviceLink : null);
              if (
                stUpd.status === conn.status &&
                stUpd.lastError === conn.lastError &&
                deviceLinkEqual(conn.deviceLink, nextDl)
              ) {
                return conn;
              }
              mutated = true;
              return {
                ...conn,
                status: stUpd.status,
                lastError: stUpd.lastError,
                deviceLink: nextDl,
              };
            }

            return conn;
          });
          return mutated ? nextList : prev;
        });

        if (qrReadyIds.length > 0 && api.getPluginConnectionConfiguration) {
          void Promise.all(
            qrReadyIds.map(async (cid) => {
              try {
                const cfg = await api.getPluginConnectionConfiguration!(cid);
                if (!mountedRef.current || cfg.status !== "ready") return;
                setConnections((prev) =>
                  prev.map((conn) =>
                    conn.id === cid
                      ? {
                          ...conn,
                          accountLabel: cfg.accountLabel || conn.accountLabel,
                          values: cfg.values,
                          secretsConfigured: cfg.secretsConfigured,
                          instructions: cfg.instructions ?? conn.instructions ?? null,
                        }
                      : conn,
                  ),
                );
              } catch {
                // Best-effort metadata hydration after QR pairing completes
              }
            }),
          );
        }

        if (anyStatusChanged) {
          onChangedRef.current?.();
        }
      } finally {
        pollInFlightRef.current = false;
      }
    };

    const timer = window.setInterval(() => {
      void tick();
    }, POLL_INTERVAL_MS);
    return () => {
      window.clearInterval(timer);
    };
  }, [active, shouldPoll, api]);

  const run = useCallback(<T,>(connectionId: string, action: () => Promise<T>): Promise<T> => {
    setBusyCounts((prev) => ({
      ...prev,
      [connectionId]: (prev[connectionId] ?? 0) + 1,
    }));

    const previous = queuesRef.current.get(connectionId) ?? Promise.resolve();
    let tailPromise!: Promise<T>;
    tailPromise = previous
      .catch(() => undefined)
      .then(() => action())
      .finally(() => {
        if (queuesRef.current.get(connectionId) === tailPromise) {
          queuesRef.current.delete(connectionId);
        }
        if (mountedRef.current) {
          setBusyCounts((prev) => {
            const count = Math.max(0, (prev[connectionId] ?? 1) - 1);
            if (count === 0) {
              const copy = { ...prev };
              delete copy[connectionId];
              return copy;
            }
            return { ...prev, [connectionId]: count };
          });
        }
      });

    queuesRef.current.set(connectionId, tailPromise);
    return tailPromise;
  }, []);

  const mergeConnection = useCallback(
    (updated: PluginConnection, options?: MergeConnectionOptions) => {
      const replaceConfig = options?.replaceConfig === true;
      if (updated.status === "ready") {
      autoRotatedExpiredRef.current.delete(updated.id);
      setDeviceLinkNotices((prev) => {
        if (prev[updated.id] !== "expired") return prev;
        const copy = { ...prev };
        delete copy[updated.id];
        return copy;
      });
    }
    setConnections((prev) => {
        const idx = prev.findIndex((c) => c.id === updated.id);
        if (idx === -1) return [...prev, updated];
        const next = [...prev];
        next[idx] = {
          ...prev[idx],
          ...updated,
          values: replaceConfig
            ? updated.values
            : Object.keys(updated.values).length > 0
              ? updated.values
              : prev[idx].values,
          secretsConfigured: replaceConfig
            ? updated.secretsConfigured
            : Object.keys(updated.secretsConfigured).length > 0
              ? updated.secretsConfigured
              : prev[idx].secretsConfigured,
          oauthCallbackMode: replaceConfig
            ? updated.oauthCallbackMode
            : updated.oauthCallbackMode ?? prev[idx].oauthCallbackMode,
          resolvedOAuthCallbackMode: replaceConfig
            ? updated.resolvedOAuthCallbackMode
            : updated.resolvedOAuthCallbackMode ?? prev[idx].resolvedOAuthCallbackMode,
          oauthLoopbackPort: replaceConfig
            ? updated.oauthLoopbackPort
            : updated.oauthLoopbackPort ?? prev[idx].oauthLoopbackPort,
          manualCallbackUrl: replaceConfig
            ? updated.manualCallbackUrl
            : updated.manualCallbackUrl ?? prev[idx].manualCallbackUrl,
          callbackUrl: replaceConfig
            ? updated.callbackUrl
            : updated.callbackUrl ?? prev[idx].callbackUrl,
          supportsWorkWebhook: replaceConfig
            ? updated.supportsWorkWebhook
            : updated.supportsWorkWebhook ?? prev[idx].supportsWorkWebhook,
          webhookPath: replaceConfig
            ? updated.webhookPath
            : updated.webhookPath ?? prev[idx].webhookPath,
          webhookUrl: replaceConfig
            ? updated.webhookUrl
            : updated.webhookUrl ?? prev[idx].webhookUrl,
          webhookReceivedAt: replaceConfig
            ? updated.webhookReceivedAt
            : updated.webhookReceivedAt ?? prev[idx].webhookReceivedAt,
        };
        return next;
      });
    },
    [],
  );

  const removeConnection = useCallback((connectionId: string) => {
    setConnections((prev) => prev.filter((c) => c.id !== connectionId));
  }, []);

  const primaryConnector = manifest?.connectors[0] ?? null;

  const setupFields = useMemo(() => {
    if (!manifest) return [];
    const seen = new Set<string>();
    const out: PluginSetupField[] = [];
    for (const f of manifest.setupFields) {
      if (!seen.has(f.name)) {
        seen.add(f.name);
        out.push(f);
      }
    }
    for (const conn of manifest.connectors) {
      for (const f of conn.setupFields) {
        if (!seen.has(f.name)) {
          seen.add(f.name);
          out.push(f);
        }
      }
    }
    return out;
  }, [manifest]);

  const setupInstructions = primaryConnector?.setupInstructions ?? null;

  const isSkillsOnly = useMemo(
    () => manifest !== null && manifest.connectors.length === 0,
    [manifest],
  );

  const isZeroConfig = useMemo(() => {
    if (!manifest) return false;
    const needsAuth = manifest.connectors.some((c) => c.auth !== "none" || c.hasDeviceLink);
    return setupFields.length === 0 && !needsAuth;
  }, [manifest, setupFields]);

  const busyById = useMemo(() => {
    const map: Record<string, boolean> = {};
    for (const [id, count] of Object.entries(busyCounts)) {
      if (count > 0) map[id] = true;
    }
    return map;
  }, [busyCounts]);

  return {
    manifest,
    primaryConnector,
    setupFields,
    setupInstructions,
    isZeroConfig,
    isSkillsOnly,
    connections,
    syncedPluginKey,
    loading,
    error,
    busyById,
    deviceLinkNotices,
    clearDeviceLinkNotice,
    refresh,
    run,
    mergeConnection,
    removeConnection,
  };
}
