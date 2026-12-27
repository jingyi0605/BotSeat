import { useEffect, useRef, useState } from "react";
import {
  macMicrophonePermission,
  type MicrophonePermission,
  usesMacMicrophonePermission,
} from "../../lib/microphone";

export function useMicrophonePermission(enabled: boolean) {
  const [level, setLevel] = useState<MicrophonePermission>("unknown");
  const [requesting, setRequesting] = useState(false);
  const revision = useRef(0);

  useEffect(() => {
    if (!enabled) return;
    if (usesMacMicrophonePermission()) {
      const refresh = () => {
        const id = ++revision.current;
        void macMicrophonePermission(false)
          .then((state) => {
            if (revision.current === id) setLevel(state);
          })
          .catch(() => {
            if (revision.current === id) setLevel("unknown");
          });
      };
      refresh();
      window.addEventListener("focus", refresh);
      return () => {
        revision.current++;
        window.removeEventListener("focus", refresh);
      };
    }

    if (typeof navigator === "undefined" || !navigator.permissions?.query) return;
    let status: PermissionStatus | undefined;
    const id = ++revision.current;
    const update = () => {
      if (status) setLevel(status.state);
    };
    void navigator.permissions
      .query({ name: "microphone" as PermissionName })
      .then((result) => {
        if (revision.current !== id) return;
        status = result;
        update();
        status.addEventListener("change", update);
      })
      .catch(() => undefined);
    return () => {
      revision.current++;
      status?.removeEventListener("change", update);
    };
  }, [enabled]);

  async function request() {
    if (!enabled || requesting) return;
    setRequesting(true);
    try {
      if (usesMacMicrophonePermission()) {
        setLevel(await macMicrophonePermission(true));
      } else {
        const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
        stream.getTracks().forEach((track) => track.stop());
        setLevel("granted");
      }
    } catch (error) {
      const denied =
        error instanceof DOMException &&
        (error.name === "NotAllowedError" || error.name === "SecurityError");
      setLevel(denied ? "denied" : "unknown");
    } finally {
      // Ignore status reads started before the permission dialog closed.
      revision.current++;
      setRequesting(false);
    }
  }

  return { level, request, requesting };
}
