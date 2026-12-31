import { useEffect, useMemo, useRef, useState } from "react";
import { resolveDesktopOrWebClientType, type EnterpriseWatermarkPolicy } from "../lib/api-client";

export interface EnterpriseWatermarkOverlayProps {
  active: boolean;
  policy?: EnterpriseWatermarkPolicy | null;
  displayName?: string;
  email?: string;
  memberId?: string;
  enterpriseName?: string;
  clientType?: string;
}

function pad2(value: number): string {
  return String(value).padStart(2, "0");
}

export function formatWatermarkDate(now: Date): string {
  return `${now.getFullYear()}-${pad2(now.getMonth() + 1)}-${pad2(now.getDate())}`;
}

export function formatWatermarkTime(now: Date): string {
  return `${pad2(now.getHours())}:${pad2(now.getMinutes())}`;
}

export function renderWatermarkTemplate(
  template: string,
  vars: {
    displayName: string;
    email: string;
    memberId: string;
    enterpriseName: string;
    date: string;
    time: string;
    clientType: string;
  },
): string {
  return (template || "{displayName} ({email}) · {date}")
    .replace(/\{displayName\}/g, vars.displayName)
    .replace(/\{email\}/g, vars.email)
    .replace(/\{memberId\}/g, vars.memberId)
    .replace(/\{enterpriseName\}/g, vars.enterpriseName)
    .replace(/\{date\}/g, vars.date)
    .replace(/\{time\}/g, vars.time)
    .replace(/\{clientType\}/g, vars.clientType);
}

function buildWatermarkTileDataUrl(
  text: string,
  policy: EnterpriseWatermarkPolicy,
  isDark: boolean,
): string | null {
  if (typeof document === "undefined") return null;
  const canvas = document.createElement("canvas");
  const ctx = canvas.getContext?.("2d");
  if (!ctx) return null;

  const spacing = Math.max(120, Math.min(480, Number(policy.spacingPx) || 220));
  const fontSize = Math.max(10, Math.min(28, Number(policy.fontSizePx) || 14));
  const opacity = Math.max(0.03, Math.min(0.4, Number(policy.opacity) || 0.1));
  const angleRad = ((Number(policy.angleDeg) || -25) * Math.PI) / 180;

  canvas.width = spacing * 2;
  canvas.height = spacing * 2;

  ctx.clearRect(0, 0, canvas.width, canvas.height);
  ctx.font = `500 ${fontSize}px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif`;
  ctx.fillStyle = isDark ? `rgba(255, 255, 255, ${opacity})` : `rgba(15, 23, 42, ${opacity})`;
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";

  const drawAt = (cx: number, cy: number) => {
    ctx.save();
    ctx.translate(cx, cy);
    ctx.rotate(angleRad);
    ctx.fillText(text, 0, 0);
    ctx.restore();
  };

  drawAt(spacing * 0.5, spacing * 0.5);
  drawAt(spacing * 1.5, spacing * 1.5);

  try {
    return canvas.toDataURL("image/png");
  } catch {
    return null;
  }
}

/**
 * Full-viewport non-interactive enterprise anti-leak watermark overlay (`Hub Spec 017`).
 * - Strictly rendered only when `active === true && policy?.enabled === true`.
 * - Adapts automatically to light/dark theme.
 * - Uses a lightweight `MutationObserver` to self-heal if removed or hidden via DevTools.
 * - Cleans up completely when switching back to Personal Space or signing out.
 */
export function EnterpriseWatermarkOverlay({
  active,
  policy,
  displayName,
  email,
  memberId,
  enterpriseName,
  clientType,
}: EnterpriseWatermarkOverlayProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const [healTick, setHealTick] = useState(0);
  const [clockMinute, setClockMinute] = useState(() => Math.floor(Date.now() / 60_000));
  const [isDark, setIsDark] = useState(() =>
    typeof document !== "undefined"
      ? document.documentElement.dataset.theme === "dark" ||
        document.documentElement.classList.contains("dark")
      : false,
  );

  useEffect(() => {
    if (typeof document === "undefined" || typeof MutationObserver === "undefined") return;
    const updateTheme = () => {
      setIsDark(
        document.documentElement.dataset.theme === "dark" ||
          document.documentElement.classList.contains("dark"),
      );
    };
    const obs = new MutationObserver(updateTheme);
    obs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme", "class"],
    });
    return () => obs.disconnect();
  }, []);

  const enabled = Boolean(active && policy?.enabled);
  const effectiveTemplate = policy?.textTemplate || "{displayName} ({email}) · {date}";
  const needsClock = enabled && /\{(date|time)\}/.test(effectiveTemplate);

  useEffect(() => {
    if (!needsClock) return;
    let intervalId: ReturnType<typeof setInterval> | null = null;
    const syncClock = () => setClockMinute(Math.floor(Date.now() / 60_000));
    syncClock();
    const delayMs = Math.max(50, 60_000 - (Date.now() % 60_000) + 50);
    const timeoutId = setTimeout(() => {
      syncClock();
      intervalId = setInterval(syncClock, 60_000);
    }, delayMs);
    return () => {
      clearTimeout(timeoutId);
      if (intervalId) clearInterval(intervalId);
    };
  }, [needsClock]);

  const text = useMemo(() => {
    if (!enabled || !policy) return "";
    // Reference clockMinute so date/time re-evaluate at each minute boundary.
    const now = new Date(clockMinute >= 0 ? Date.now() : Date.now());
    return renderWatermarkTemplate(policy.textTemplate, {
      displayName: displayName?.trim() || "Enterprise User",
      email: email?.trim() || "",
      memberId: memberId?.trim() || "",
      enterpriseName: enterpriseName?.trim() || "Enterprise",
      date: formatWatermarkDate(now),
      time: formatWatermarkTime(now),
      clientType: clientType?.trim() || resolveDesktopOrWebClientType(),
    });
  }, [enabled, policy, displayName, email, memberId, enterpriseName, clientType, clockMinute]);

  const tileUrl = useMemo(() => {
    if (!enabled || !policy || !text) return null;
    return buildWatermarkTileDataUrl(text, policy, isDark);
  }, [enabled, policy, text, isDark]);

  // Self-healing MutationObserver: re-render if overlay node is removed or style-tampered.
  useEffect(() => {
    if (!enabled || typeof MutationObserver === "undefined") return;
    const el = hostRef.current;
    if (!el || !el.parentElement) return;
    const parent = el.parentElement;
    const observer = new MutationObserver((mutations) => {
      for (const m of mutations) {
        if (m.type === "childList") {
          if (!parent.contains(el)) {
            setHealTick((t) => t + 1);
            return;
          }
        } else if (m.type === "attributes" && m.target === el) {
          const cs = window.getComputedStyle(el);
          if (cs.display === "none" || cs.visibility === "hidden" || Number(cs.opacity) < 0.9) {
            setHealTick((t) => t + 1);
            return;
          }
        }
      }
    });
    observer.observe(parent, { childList: true });
    observer.observe(el, { attributes: true, attributeFilter: ["style", "class", "hidden"] });
    return () => observer.disconnect();
  }, [enabled, healTick]);

  if (!enabled || !tileUrl) return null;

  return (
    <div
      key={`wm-${healTick}`}
      ref={hostRef}
      data-testid="enterprise-watermark-overlay"
      aria-hidden="true"
      style={{
        position: "fixed",
        inset: 0,
        zIndex: 2147483640,
        pointerEvents: "none",
        userSelect: "none",
        backgroundImage: `url(${tileUrl})`,
        backgroundRepeat: "repeat",
        opacity: 1,
        display: "block",
        visibility: "visible",
      }}
    />
  );
}
