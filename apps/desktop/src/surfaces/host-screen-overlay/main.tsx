import { type CSSProperties, StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type OverlaySessionState = "idle" | "active" | "stopped";
type OverlayMode = "pill" | "border";

interface OverlayStatePayload {
  state: OverlaySessionState;
  locale: string;
  mode?: OverlayMode;
}

const OVERLAY_COPY = {
  "en-US": {
    activeTitle: "Bot is controlling this computer",
    activeHint: "Esc × 2",
    stop: "Stop",
    pausedTitle: "Screen control paused",
    resume: "Resume",
  },
  "zh-CN": {
    activeTitle: "机器人正在控制此电脑",
    activeHint: "连按两次 Esc",
    stop: "停止",
    pausedTitle: "已暂停本机屏幕控制",
    resume: "恢复",
  },
} as const;

const SYSTEM_FONT =
  '-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Segoe UI", sans-serif';

const OVERLAY_STYLES: Record<string, CSSProperties> = {
  centerShell: {
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    width: "100vw",
    height: "100vh",
    fontFamily: SYSTEM_FONT,
  },
  pill: {
    display: "inline-flex",
    alignItems: "center",
    gap: 10,
    height: 38,
    padding: "0 10px 0 14px",
    borderRadius: 999,
    backgroundColor: "rgba(24, 24, 27, 0.88)",
    color: "#fafafa",
    border: "1px solid rgba(255, 255, 255, 0.16)",
    boxShadow: "0 8px 24px rgba(0, 0, 0, 0.32)",
    backdropFilter: "blur(18px)",
    WebkitBackdropFilter: "blur(18px)",
    fontSize: 13,
    lineHeight: 1,
    whiteSpace: "nowrap",
  },
  statusLabel: { fontWeight: 500 },
  hintBadge: {
    padding: "2px 6px",
    borderRadius: 6,
    fontSize: 11,
    color: "rgba(255, 255, 255, 0.68)",
    backgroundColor: "rgba(255, 255, 255, 0.1)",
  },
  actionRow: { display: "inline-flex", alignItems: "center", gap: 6 },
  resumeBtn: {
    padding: "5px 12px",
    border: "none",
    borderRadius: 999,
    backgroundColor: "#2563eb",
    color: "#ffffff",
    fontSize: 12,
    fontWeight: 600,
    cursor: "pointer",
  },
  stopBtn: {
    padding: "5px 12px",
    border: "none",
    borderRadius: 999,
    backgroundColor: "#dc2626",
    color: "#ffffff",
    fontSize: 12,
    fontWeight: 600,
    cursor: "pointer",
  },
};

function BorderFrame({ paused }: { paused: boolean }) {
  const frameStyle: CSSProperties = {
    position: "fixed",
    inset: 0,
    boxSizing: "border-box",
    borderRadius: 12,
    pointerEvents: "none",
    border: paused
      ? "3px solid rgba(245, 158, 11, 0.85)"
      : "3px solid rgba(239, 68, 68, 0.88)",
    boxShadow: paused
      ? "inset 0 0 18px rgba(245, 158, 11, 0.35)"
      : "inset 0 0 22px rgba(239, 68, 68, 0.42)",
  };
  return <div aria-hidden="true" style={frameStyle} />;
}

function ScreenControlOverlayApp() {
  const defaultMode: OverlayMode =
    new URLSearchParams(window.location.search).get("mode") === "border" ? "border" : "pill";
  const [overlay, setOverlay] = useState<OverlayStatePayload>({
    state: "idle",
    locale: "zh-CN",
    mode: defaultMode,
  });

  useEffect(() => {
    let mounted = true;
    let stopListening: (() => void) | null = null;

    void listen<OverlayStatePayload>("host-screen-overlay:state", (ev) => {
      if (!mounted) return;
      setOverlay({
        state: ev.payload.state,
        locale: ev.payload.locale || "zh-CN",
        mode: ev.payload.mode ?? defaultMode,
      });
    }).then((unlisten) => {
      if (mounted) stopListening = unlisten;
      else unlisten();
    });

    void invoke("host_screen_overlay_ready").catch(() => undefined);

    return () => {
      mounted = false;
      stopListening?.();
    };
  }, [defaultMode]);

  if (overlay.state === "idle") return null;

  const paused = overlay.state === "stopped";
  const mode = overlay.mode ?? defaultMode;

  if (mode === "border") {
    return <BorderFrame paused={paused} />;
  }

  const copy = overlay.locale === "en-US" ? OVERLAY_COPY["en-US"] : OVERLAY_COPY["zh-CN"];
  const dotStyle: CSSProperties = {
    width: 8,
    height: 8,
    flexShrink: 0,
    borderRadius: "50%",
    backgroundColor: paused ? "#f59e0b" : "#ef4444",
    boxShadow: paused
      ? "0 0 0 3px rgba(245, 158, 11, 0.25)"
      : "0 0 0 3px rgba(239, 68, 68, 0.28)",
  };

  const triggerResume = () => {
    void invoke("host_screen_resume").catch(() => undefined);
  };
  const triggerStop = () => {
    void invoke("host_screen_stop").catch(() => undefined);
  };

  return (
    <div style={OVERLAY_STYLES.centerShell}>
      <div role="status" style={OVERLAY_STYLES.pill}>
        <span aria-hidden="true" style={dotStyle} />
        <span style={OVERLAY_STYLES.statusLabel}>
          {paused ? copy.pausedTitle : copy.activeTitle}
        </span>

        {!paused && <span style={OVERLAY_STYLES.hintBadge}>{copy.activeHint}</span>}

        <div style={OVERLAY_STYLES.actionRow}>
          {paused && (
            <button type="button" style={OVERLAY_STYLES.resumeBtn} onClick={triggerResume}>
              {copy.resume}
            </button>
          )}
          <button type="button" style={OVERLAY_STYLES.stopBtn} onClick={triggerStop}>
            {copy.stop}
          </button>
        </div>
      </div>
    </div>
  );
}

const mountNode = document.getElementById("root");
if (mountNode) {
  createRoot(mountNode).render(
    <StrictMode>
      <ScreenControlOverlayApp />
    </StrictMode>,
  );
}
