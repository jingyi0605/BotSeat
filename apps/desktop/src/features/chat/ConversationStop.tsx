import { useEffect, useRef, useState } from "react";
import { Square } from "lucide-react";
import {
  Banner,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  IconButton,
} from "../../components/ui";
import type { AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { ChannelActivityRun } from "../../lib/types";
import { isActiveRun } from "./transcript";

const backgroundOrigins = new Set(["routine", "subagent", "voice_digest_silent", "voice_background"]);

export function conversationTargets(runs: ChannelActivityRun[], channelId: string) {
  const active = runs.filter((run) =>
    run.channelId === channelId && run.runId && isActiveRun(run) &&
    !run.routine && !backgroundOrigins.has(run.origin ?? ""),
  );
  const running = active.filter((run) => run.status === "running").sort((a, b) =>
    Date.parse(b.createdAt) - Date.parse(a.createdAt) || b.runId.localeCompare(a.runId),
  );
  return {
    current: running[0]?.runId,
    running: running.map((run) => run.runId),
    expected: active.map((run) => run.runId),
  };
}

type Target = { runId: string } | { expected: string[]; running: string[] };
type StopState =
  | { kind: "pending" }
  | { kind: "awaiting_cancel"; mode: "single" | "round" }
  | { kind: "failed"; target: Target }
  | { kind: "background" };

export function useConversationStop({
  api, channelId, channelKind, runs, disabled, t, refresh,
  starting = false,
  onEarlyStopResolved,
  pollNow,
}: {
  api: WorkspaceApi | null;
  channelId: string | null;
  channelKind: string | null;
  runs: ChannelActivityRun[];
  disabled: boolean;
  t: (key: AppMessageKey) => string;
  refresh: (finished: string[]) => void;
  /** True from the moment the user submits a message until a real run starts or settles. */
  starting?: boolean;
  /** Invoked when a stop completes so the caller can clear optimistic awaiting state. */
  onEarlyStopResolved?: (channelId: string) => void;
  /** Triggers an immediate activity poll while waiting for a newly-sent run to appear. */
  pollNow?: () => void;
}) {
  const [states, setStates] = useState<Record<string, StopState | undefined>>({});
  const selected = useRef({ channelId, api });
  selected.current = { channelId, api };
  const pollNowRef = useRef(pollNow);
  pollNowRef.current = pollNow;
  const onEarlyStopResolvedRef = useRef(onEarlyStopResolved);
  onEarlyStopResolvedRef.current = onEarlyStopResolved;

  const supported = Boolean(
    channelId &&
      api &&
      (channelKind === "bot_dm" || channelKind === "bot_side_chat" || channelKind === "group"),
  );
  const { current, running, expected } = supported && channelId
    ? conversationTargets(runs, channelId)
    : { current: undefined, running: [] as string[], expected: [] as string[] };
  const activeTargetId = current ?? expected[0];
  const state = channelId ? states[channelId] : undefined;
  const pending = state?.kind === "pending" || state?.kind === "awaiting_cancel";

  const updateFor = (targetChannelId: string, next?: StopState) =>
    setStates((prev) => ({ ...prev, [targetChannelId]: next }));

  const stop = async (target: Target) => {
    if (!supported || !channelId || !api || disabled || state?.kind === "pending") return;
    const targetChannelId = channelId;
    const targetApi = api;
    updateFor(targetChannelId, { kind: "pending" });
    try {
      const result = "runId" in target
        ? await targetApi.cancelRun(target.runId)
        : await targetApi.stopChannelRound(targetChannelId, target.expected);
      updateFor(targetChannelId, result.backgroundWorkPending ? { kind: "background" } : undefined);
      onEarlyStopResolvedRef.current?.(targetChannelId);
      if (selected.current.channelId === targetChannelId && selected.current.api === targetApi) {
        // A stale request must never hide the new round or the queued follow-up.
        const finished = "runId" in target
          ? [target.runId]
          : result.stale ? target.running : result.stoppedRunIds ?? [];
        refresh(finished);
      }
    } catch {
      // A 503 may follow a committed cancellation. Retry the original IDs even
      // if the activity endpoint no longer lists them.
      updateFor(targetChannelId, { kind: "failed", target });
    }
  };
  const stopRef = useRef(stop);
  stopRef.current = stop;

  const expectedKey = expected.join(",");
  const runningKey = running.join(",");
  useEffect(() => {
    if (!supported || !channelId || state?.kind !== "awaiting_cancel") return;
    if (activeTargetId) {
      const target: Target = state.mode === "round"
        ? { expected, running }
        : { runId: activeTargetId };
      void stopRef.current(target);
      return;
    }
    if (!starting) {
      updateFor(channelId, undefined);
      return;
    }
    pollNowRef.current?.();
    const timer = window.setInterval(() => {
      pollNowRef.current?.();
    }, 250);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [supported, channelId, state?.kind, activeTargetId, expectedKey, runningKey, starting]);

  if (!supported || !channelId || !api) return {};

  const update = (next?: StopState) => updateFor(channelId, next);
  const requestEarlyStop = (mode: "single" | "round") => {
    if (disabled || pending) return;
    update({ kind: "awaiting_cancel", mode });
    pollNowRef.current?.();
  };

  const notice = state && !pending && (
    <div className="max-w-[var(--bs-chat-max,760px)] mx-auto pointer-events-auto" role="status">
      <Banner tone={state.kind === "failed" ? "danger" : "warning"}>
        {state.kind === "failed" ? (
          <>
            {t("chatStopFailed")}
            <button type="button" className="mx-2 underline" disabled={disabled}
              onClick={() => void stop(state.target)}>{t("retry")}</button>
          </>
        ) : t("chatBackgroundPending")}
        <button type="button" className="ml-2 underline" onClick={() => update()}>{t("close")}</button>
      </Banner>
    </div>
  );
  if (!activeTargetId && !pending && !starting) return { notice };
  const group = channelKind === "group";
  const showGroupMenu = group && Boolean(current) && !pending;
  const handleDirectClick = () => {
    if (group) {
      if (expected.length > 0) {
        void stop({ expected, running });
      } else {
        requestEarlyStop("round");
      }
      return;
    }
    if (activeTargetId) {
      void stop({ runId: activeTargetId });
    } else {
      requestEarlyStop("single");
    }
  };
  const button = (
    <IconButton
      label={t(pending ? "chatStopping" : "chatStopReply")}
      variant="primary"
      pill
      loading={pending}
      disabled={disabled}
      onClick={showGroupMenu ? undefined : handleDirectClick}
    >
      <Square fill="currentColor" strokeWidth={0} className="scale-[0.7]" />
    </IconButton>
  );
  if (!showGroupMenu) return { button, notice };
  return {
    notice,
    button: (
      <DropdownMenu key={current}>
        <DropdownMenuTrigger asChild>{button}</DropdownMenuTrigger>
        <DropdownMenuContent side="top" align="end">
          <DropdownMenuItem onSelect={() => void stop({ runId: current! })}>
            {t("chatStopCurrentBot")}
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => void stop({ expected, running })}>
            {t("chatStopRound")}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
    ),
  };
}
