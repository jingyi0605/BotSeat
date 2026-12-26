/**
 * Dual-mode dictation key state machine supporting push-to-hold and quick
 * double-tap hands-free capture (e.g., bound to a standalone Fn key).
 *
 * Behavior summary:
 * - Holding the key records while depressed and submits on release.
 * - Tapping twice within the double-tap window locks recording open until a
 *   subsequent key press concludes it.
 * - Because capture starts immediately on key-down, a lone short tap silently
 *   discards the recording once the double-tap window expires.
 */

/** Maximum press duration (ms) classified as a tap rather than a hold. */
export const DICTATE_TAP_MS = 300;
/** Window (ms) after releasing a tap to detect the second tap for hands-free lock. */
export const DICTATE_DOUBLE_MS = 350;
/** Minimum recording duration (ms) below which hands-free stops cancel quietly. */
export const DICTATE_MIN_RECORDING_MS = 400;

export interface DictateTarget {
  state(): string;
  /** True while microphone acquisition or recording is in flight. */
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

type GesturePhase = "idle" | "holding" | "tapWindow" | "locked";

export function createDictateGesture(
  target: DictateTarget,
  clock: () => number = Date.now,
): DictateGesture {
  let phase: GesturePhase = "idle";
  let downTimestamp = 0;
  let tapWindowTimer: ReturnType<typeof setTimeout> | null = null;

  const cancelTapTimer = () => {
    if (tapWindowTimer !== null) {
      clearTimeout(tapWindowTimer);
      tapWindowTimer = null;
    }
  };

  const concludeRecording = () => {
    const tooShort = target.elapsedMs() < DICTATE_MIN_RECORDING_MS;
    if (target.state() === "requesting" || tooShort) {
      target.cancel();
    } else {
      target.stop();
    }
  };

  const armDoubleTapWindow = () => {
    phase = "tapWindow";
    tapWindowTimer = setTimeout(() => {
      tapWindowTimer = null;
      if (phase !== "tapWindow") return;
      phase = "idle";
      if (target.active()) {
        target.cancel();
      }
    }, DICTATE_DOUBLE_MS);
  };

  return {
    press() {
      // Reconcile if recording was aborted externally (Escape, mic toggle, or error).
      if ((phase === "tapWindow" || phase === "locked") && !target.active()) {
        cancelTapTimer();
        phase = "idle";
      }

      if (phase === "locked") {
        phase = "idle";
        concludeRecording();
        return;
      }

      if (phase === "tapWindow") {
        cancelTapTimer();
        phase = "locked";
        return;
      }

      if (phase === "holding" || target.state() === "processing") {
        return;
      }

      if (target.active()) {
        // Recording began outside this gesture (e.g., mic button); press ends it.
        concludeRecording();
        return;
      }

      phase = "holding";
      downTimestamp = clock();
      target.start();
    },

    release() {
      if (phase !== "holding") return;
      const heldDuration = clock() - downTimestamp;
      if (heldDuration >= DICTATE_TAP_MS) {
        phase = "idle";
        if (target.state() === "requesting") {
          target.cancel();
        } else {
          target.stop();
        }
        return;
      }
      armDoubleTapWindow();
    },

    reset() {
      cancelTapTimer();
      phase = "idle";
    },
  };
}
