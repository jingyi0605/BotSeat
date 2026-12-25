/**
 * Hold-to-dictate / double-press hands-free gesture for a held key such as standalone Fn
 * (Spec 012.1 requirement 5; ported from the original `hooks/dictate-gesture.ts`).
 *
 * - Hold it: records while held; letting go transcribes.
 * - Press it twice quickly: keeps recording hands-free until it is pressed again.
 *
 * The first press starts the microphone at once (a hold needs it); released quickly, the
 * recording waits a moment for the second press and is dropped quietly if none comes.
 */

/** A press shorter than this is a tap (half of a double press), not a hold. */
export const DICTATE_TAP_MS = 300;
/** How soon the second press of a double press must come. */
export const DICTATE_DOUBLE_MS = 350;
/** Recordings shorter than this would only report "too short": they are dropped quietly. */
export const DICTATE_MIN_RECORDING_MS = 400;

export interface DictateTarget {
  state(): string;
  /** Recording, or about to (the microphone is being opened). */
  active(): boolean;
  start(): void;
  stop(): void;
  cancel(): void;
  elapsedMs(): number;
}

export interface DictateGesture {
  press(): void;
  release(): void;
  reset(): void;
}

export function createDictateGesture(
  target: DictateTarget,
  now: () => number = Date.now,
): DictateGesture {
  let mode: "idle" | "holding" | "waiting" | "handsFree" = "idle";
  let pressedAt = 0;
  let waitTimer: ReturnType<typeof setTimeout> | undefined;
  const clearWait = () => {
    if (waitTimer) clearTimeout(waitTimer);
    waitTimer = undefined;
  };
  const finish = () => {
    if (target.state() === "requesting" || target.elapsedMs() < DICTATE_MIN_RECORDING_MS) {
      target.cancel();
    } else {
      target.stop();
    }
  };

  return {
    press() {
      // Esc, an error or the mic button may have ended it meanwhile.
      if (mode !== "idle" && mode !== "holding" && !target.active()) {
        clearWait();
        mode = "idle";
      }
      if (mode === "handsFree") {
        mode = "idle";
        finish();
        return;
      }
      if (mode === "waiting") {
        // The second press: keep going, hands-free.
        clearWait();
        mode = "handsFree";
        return;
      }
      if (mode === "holding" || target.state() === "processing") return;
      if (target.active()) {
        // Started another way (the mic button): the key ends it.
        finish();
        return;
      }
      mode = "holding";
      pressedAt = now();
      target.start();
    },
    release() {
      if (mode !== "holding") return;
      if (now() - pressedAt >= DICTATE_TAP_MS) {
        // A deliberate hold always ends as a recording.
        mode = "idle";
        if (target.state() === "requesting") target.cancel();
        else target.stop();
        return;
      }
      mode = "waiting";
      waitTimer = setTimeout(() => {
        waitTimer = undefined;
        if (mode !== "waiting") return;
        mode = "idle";
        if (target.active()) target.cancel();
      }, DICTATE_DOUBLE_MS);
    },
    reset() {
      clearWait();
      mode = "idle";
    },
  };
}
