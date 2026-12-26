import { type CSSProperties, StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

type RiskCategory = "send" | "delete" | "payment" | "credentials";

interface ConfirmRequestPayload {
  requestId: string;
  category: RiskCategory;
  reason: string;
  targetSummary: string;
  timeoutMs: number;
  deadlineAt: number;
  locale: string;
}

const MESSAGES = {
  "en-US": {
    heading: "Confirm sensitive action",
    body: "A bot requested a sensitive operation on this computer. It will be aborted automatically when the timer reaches zero.",
    tags: {
      send: "Send / submit",
      delete: "Delete content",
      payment: "Payment / purchase",
      credentials: "Enter credentials",
    },
    targetCaption: "Target",
    formatTimer: (sec: number) => `Cancels automatically in ${sec}s`,
    rejectLabel: "Cancel",
    approveLabel: "Run now",
  },
  "zh-CN": {
    heading: "确认敏感操作",
    body: "机器人请求在本机执行高风险操作。若倒计时归零前未确认，操作将被自动中止。",
    tags: {
      send: "发送消息 / 提交",
      delete: "删除内容",
      payment: "付款 / 购买",
      credentials: "输入凭据",
    },
    targetCaption: "目标控件",
    formatTimer: (sec: number) => `将在 ${sec} 秒后自动取消`,
    rejectLabel: "取消",
    approveLabel: "立即执行",
  },
} as const;

const SYSTEM_FONT =
  '-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Segoe UI", sans-serif';

const STYLES: Record<string, CSSProperties> = {
  viewport: {
    display: "flex",
    alignItems: "center",
    justifyContent: "center",
    width: "100vw",
    height: "100vh",
    padding: 12,
    boxSizing: "border-box",
    fontFamily: SYSTEM_FONT,
  },
  card: {
    width: "100%",
    padding: 18,
    borderRadius: 16,
    boxSizing: "border-box",
    display: "flex",
    flexDirection: "column",
    gap: 12,
    color: "#fafafa",
    backgroundColor: "rgba(24, 24, 27, 0.96)",
    border: "1px solid rgba(255, 255, 255, 0.14)",
    boxShadow: "0 18px 40px rgba(0, 0, 0, 0.42)",
  },
  headerRow: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 8,
  },
  titleText: { fontSize: 15, fontWeight: 600 },
  categoryChip: {
    padding: "3px 8px",
    borderRadius: 999,
    fontSize: 11,
    fontWeight: 600,
    whiteSpace: "nowrap",
    color: "#fbbf24",
    backgroundColor: "rgba(245, 158, 11, 0.2)",
  },
  bodyCopy: {
    margin: 0,
    fontSize: 12,
    lineHeight: 1.5,
    color: "rgba(255, 255, 255, 0.72)",
  },
  targetBox: {
    display: "flex",
    justifyContent: "space-between",
    gap: 8,
    padding: "8px 10px",
    borderRadius: 10,
    overflow: "hidden",
    fontSize: 12,
    backgroundColor: "rgba(255, 255, 255, 0.06)",
  },
  targetCaption: { flexShrink: 0, color: "rgba(255, 255, 255, 0.56)" },
  targetValue: {
    fontWeight: 500,
    overflow: "hidden",
    whiteSpace: "nowrap",
    textOverflow: "ellipsis",
  },
  footerRow: {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 10,
    marginTop: 4,
  },
  countdownText: { fontSize: 12, color: "rgba(255, 255, 255, 0.65)" },
  buttonGroup: { display: "flex", gap: 8 },
  cancelBtn: {
    padding: "7px 14px",
    borderRadius: 8,
    border: "1px solid rgba(255, 255, 255, 0.18)",
    backgroundColor: "transparent",
    color: "#fafafa",
    fontSize: 12,
    fontWeight: 500,
    cursor: "pointer",
  },
  confirmBtn: {
    padding: "7px 14px",
    borderRadius: 8,
    border: "none",
    backgroundColor: "#dc2626",
    color: "#ffffff",
    fontSize: 12,
    fontWeight: 600,
    cursor: "pointer",
  },
};

function secondsUntil(deadlineMs: number, minSeconds: number): number {
  const raw = Math.ceil((deadlineMs - Date.now()) / 1000);
  return Math.max(minSeconds, raw);
}

function sendDecision(requestId: string, confirmed: boolean): void {
  void invoke("host_screen_confirm_respond", { requestId, confirmed }).catch(() => undefined);
}

function ScreenControlConfirmApp() {
  const [pending, setPending] = useState<ConfirmRequestPayload | null>(null);
  const [secondsLeft, setSecondsLeft] = useState(0);

  useEffect(() => {
    let mounted = true;
    let disposeListener: (() => void) | null = null;

    void listen<ConfirmRequestPayload | null>("host-screen-confirm:request", (ev) => {
      if (!mounted) return;
      const incoming = ev.payload;
      setPending(incoming);
      if (incoming) {
        setSecondsLeft(secondsUntil(incoming.deadlineAt, 1));
      }
    }).then((unlisten) => {
      if (mounted) disposeListener = unlisten;
      else unlisten();
    });

    void invoke("host_screen_confirm_ready").catch(() => undefined);

    return () => {
      mounted = false;
      disposeListener?.();
    };
  }, []);

  useEffect(() => {
    if (!pending) return undefined;
    const syncTimer = () => {
      setSecondsLeft(secondsUntil(pending.deadlineAt, 0));
    };
    syncTimer();
    const intervalId = window.setInterval(syncTimer, 250);
    return () => window.clearInterval(intervalId);
  }, [pending]);

  useEffect(() => {
    if (!pending) return undefined;
    const handleEsc = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        sendDecision(pending.requestId, false);
      }
    };
    window.addEventListener("keydown", handleEsc);
    return () => window.removeEventListener("keydown", handleEsc);
  }, [pending]);

  if (!pending) return null;

  const copy = pending.locale === "en-US" ? MESSAGES["en-US"] : MESSAGES["zh-CN"];
  const riskTag = copy.tags[pending.category] ?? pending.category;

  return (
    <div style={STYLES.viewport}>
      <div role="alertdialog" aria-modal="true" style={STYLES.card}>
        <header style={STYLES.headerRow}>
          <span style={STYLES.titleText}>{copy.heading}</span>
          <span style={STYLES.categoryChip}>{riskTag}</span>
        </header>

        <p style={STYLES.bodyCopy}>{copy.body}</p>

        <div style={STYLES.targetBox}>
          <span style={STYLES.targetCaption}>{copy.targetCaption}</span>
          <span style={STYLES.targetValue}>{pending.targetSummary}</span>
        </div>

        <footer style={STYLES.footerRow}>
          <span style={STYLES.countdownText}>{copy.formatTimer(secondsLeft)}</span>
          <div style={STYLES.buttonGroup}>
            <button
              type="button"
              style={STYLES.cancelBtn}
              onClick={() => sendDecision(pending.requestId, false)}
            >
              {copy.rejectLabel}
            </button>
            <button
              type="button"
              style={STYLES.confirmBtn}
              onClick={() => sendDecision(pending.requestId, true)}
            >
              {copy.approveLabel}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}

const mountNode = document.getElementById("root");
if (mountNode) {
  createRoot(mountNode).render(
    <StrictMode>
      <ScreenControlConfirmApp />
    </StrictMode>,
  );
}
