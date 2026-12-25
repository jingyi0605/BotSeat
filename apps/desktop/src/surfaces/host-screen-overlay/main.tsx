import { StrictMode, useEffect, useState } from "react";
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

const COPY = {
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

function ScreenControlOverlayApp() {
  const initialMode: OverlayMode =
    new URLSearchParams(window.location.search).get("mode") === "border" ? "border" : "pill";
  const [payload, setPayload] = useState<OverlayStatePayload>({
    state: "idle",
    locale: "zh-CN",
    mode: initialMode,
  });

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;
    void listen<OverlayStatePayload>("host-screen-overlay:state", (ev) => {
      if (active) {
        setPayload({
          state: ev.payload.state,
          locale: ev.payload.locale || "zh-CN",
          mode: ev.payload.mode ?? initialMode,
        });
      }
    }).then((fn) => {
      if (!active) fn();
      else unlisten = fn;
    });
    void invoke("host_screen_overlay_ready").catch(() => {});
    return () => {
      active = false;
      unlisten?.();
    };
  }, [initialMode]);

  if (payload.state === "idle") return null;

  const isPaused = payload.state === "stopped";
  const mode = payload.mode ?? initialMode;

  if (mode === "border") {
    return (
      <div
        aria-hidden="true"
        style={{
          position: "fixed",
          inset: 0,
          boxSizing: "border-box",
          border: isPaused
            ? "3px solid rgba(245, 158, 11, 0.85)"
            : "3px solid rgba(239, 68, 68, 0.88)",
          boxShadow: isPaused
            ? "inset 0 0 18px rgba(245, 158, 11, 0.35)"
            : "inset 0 0 22px rgba(239, 68, 68, 0.42)",
          borderRadius: 12,
          pointerEvents: "none",
        }}
      />
    );
  }

  const text = payload.locale === "en-US" ? COPY["en-US"] : COPY["zh-CN"];

  return (
    <div
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "center",
        width: "100vw",
        height: "100vh",
        fontFamily:
          '-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Segoe UI", sans-serif',
      }}
    >
      <div
        role="status"
        style={{
          display: "inline-flex",
          alignItems: "center",
          gap: 10,
          height: 38,
          padding: "0 10px 0 14px",
          borderRadius: 999,
          background: "rgba(24, 24, 27, 0.88)",
          color: "#fafafa",
          border: "1px solid rgba(255, 255, 255, 0.16)",
          boxShadow: "0 8px 24px rgba(0, 0, 0, 0.32)",
          backdropFilter: "blur(18px)",
          WebkitBackdropFilter: "blur(18px)",
          fontSize: 13,
          lineHeight: 1,
          whiteSpace: "nowrap",
        }}
      >
        <span
          aria-hidden="true"
          style={{
            width: 8,
            height: 8,
            borderRadius: "50%",
            background: isPaused ? "#f59e0b" : "#ef4444",
            boxShadow: isPaused
              ? "0 0 0 3px rgba(245, 158, 11, 0.25)"
              : "0 0 0 3px rgba(239, 68, 68, 0.28)",
            flexShrink: 0,
          }}
        />
        <span style={{ fontWeight: 500 }}>
          {isPaused ? text.pausedTitle : text.activeTitle}
        </span>
        {!isPaused ? (
          <span
            style={{
              fontSize: 11,
              color: "rgba(255, 255, 255, 0.68)",
              padding: "2px 6px",
              borderRadius: 6,
              background: "rgba(255, 255, 255, 0.1)",
            }}
          >
            {text.activeHint}
          </span>
        ) : null}
        {isPaused ? (
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
            <button
              onClick={() => void invoke("host_screen_resume").catch(() => {})}
              style={{
                border: "none",
                borderRadius: 999,
                padding: "5px 12px",
                background: "#2563eb",
                color: "#ffffff",
                fontSize: 12,
                fontWeight: 600,
                cursor: "pointer",
              }}
              type="button"
            >
              {text.resume}
            </button>
            <button
              onClick={() => void invoke("host_screen_stop").catch(() => {})}
              style={{
                border: "none",
                borderRadius: 999,
                padding: "5px 12px",
                background: "#dc2626",
                color: "#ffffff",
                fontSize: 12,
                fontWeight: 600,
                cursor: "pointer",
              }}
              type="button"
            >
              {text.stop}
            </button>
          </span>
        ) : (
          <button
            onClick={() => void invoke("host_screen_stop").catch(() => {})}
            style={{
              border: "none",
              borderRadius: 999,
              padding: "5px 12px",
              background: "#dc2626",
              color: "#ffffff",
              fontSize: 12,
              fontWeight: 600,
              cursor: "pointer",
            }}
            type="button"
          >
            {text.stop}
          </button>
        )}
      </div>
    </div>
  );
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <ScreenControlOverlayApp />
    </StrictMode>,
  );
}
