import { useRef, useState } from "react";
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
type StopState = { kind: "pending" } | { kind: "failed"; target: Target } | { kind: "background" };

export function useConversationStop({
  api, channelId, channelKind, runs, disabled, t, refresh,
}: {
  api: WorkspaceApi | null;
  channelId: string | null;
  channelKind: string | null;
  runs: ChannelActivityRun[];
  disabled: boolean;
  t: (key: AppMessageKey) => string;
  refresh: (finished: string[]) => void;
}) {
  const [states, setStates] = useState<Record<string, StopState | undefined>>({});
  const selected = useRef({ channelId, api });
  selected.current = { channelId, api };
  if (!channelId || !api || (channelKind !== "bot_dm" && channelKind !== "group")) return {};

  const { current, running, expected } = conversationTargets(runs, channelId);
  const state = states[channelId];
  const pending = state?.kind === "pending";
  const update = (next?: StopState) => setStates((prev) => ({ ...prev, [channelId]: next }));
  const stop = async (target: Target) => {
    if (disabled || pending) return;
    update({ kind: "pending" });
    try {
      const result = "runId" in target
        ? await api.cancelRun(target.runId)
        : await api.stopChannelRound(channelId, target.expected);
      update(result.backgroundWorkPending ? { kind: "background" } : undefined);
      if (selected.current.channelId === channelId && selected.current.api === api) {
        // A stale request must never hide the new round or the queued follow-up.
        const finished = "runId" in target
          ? [target.runId]
          : result.stale ? target.running : result.stoppedRunIds ?? [];
        refresh(finished);
      }
    } catch {
      // A 503 may follow a committed cancellation. Retry the original IDs even
      // if the activity endpoint no longer lists them.
      update({ kind: "failed", target });
    }
  };

  const notice = state && state.kind !== "pending" && (
    <div className="max-w-[760px] mx-auto pointer-events-auto" role="status">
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
  if (!current && !pending) return { notice };
  const group = channelKind === "group";
  const button = (
    <IconButton
      label={t(pending ? "chatStopping" : "chatStopReply")}
      variant="primary"
      pill
      loading={pending}
      disabled={disabled}
      onClick={group ? undefined : () => void stop({ runId: current })}
    >
      <Square fill="currentColor" strokeWidth={0} className="scale-[0.7]" />
    </IconButton>
  );
  if (!group || pending) return { button, notice };
  return {
    notice,
    button: (
      <DropdownMenu key={current}>
        <DropdownMenuTrigger asChild>{button}</DropdownMenuTrigger>
        <DropdownMenuContent side="top" align="end">
          <DropdownMenuItem onSelect={() => void stop({ runId: current })}>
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
