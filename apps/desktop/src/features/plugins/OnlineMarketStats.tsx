import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { translate, translateVars } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { OnlineDirectorySourceCount, OnlineDirectoryStats } from "../../lib/types";

const STORAGE_KEY = "botseat.onlineDirectoryStats.v1";
/** While the server recounts in the background, ask again this often. */
const POLL_MS = 5000;
/** Give up polling after about one minute; the next visit asks again. */
const MAX_POLLS = 12;

function isSourceCount(value: unknown): value is OnlineDirectorySourceCount {
  if (!value || typeof value !== "object") return false;
  const item = value as Partial<OnlineDirectorySourceCount>;
  return (
    typeof item.source === "string" &&
    (item.count === null || typeof item.count === "number")
  );
}

function readCached(): OnlineDirectoryStats | null {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<OnlineDirectoryStats>;
    if (typeof parsed.total !== "number" || !Array.isArray(parsed.sources)) return null;
    const sources = parsed.sources.filter(isSourceCount).map((s) => ({
      source: s.source,
      count: s.count,
      capped: Boolean(s.capped),
    }));
    if (sources.length === 0) return null;
    return {
      total: parsed.total,
      capped: Boolean(parsed.capped) || sources.some((s) => s.count !== null && s.capped),
      sources,
      updatedAt: typeof parsed.updatedAt === "string" ? parsed.updatedAt : null,
      refreshing: false,
    };
  } catch {
    return null;
  }
}

function writeCached(stats: OnlineDirectoryStats) {
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(stats));
  } catch {
    /* storage is only a display cache */
  }
}

/**
 * Online market app counts. The server keeps the authoritative copy and refreshes it once a
 * day; the last answer is also kept in localStorage so the count shows up instantly.
 */
export function useOnlineDirectoryStats(
  api: Pick<WorkspaceApi, "getOnlineDirectoryStats"> | null | undefined,
): OnlineDirectoryStats | null {
  const [stats, setStats] = useState<OnlineDirectoryStats | null>(readCached);

  useEffect(() => {
    const load = api?.getOnlineDirectoryStats?.bind(api);
    if (!load) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let polls = 0;
    const tick = async () => {
      try {
        const next = await load();
        if (cancelled) return;
        // A first-ever count is still incomplete while it refreshes; keep it off the screen.
        if (next.updatedAt === null && next.refreshing) {
          setStats((prev) => prev);
        } else {
          setStats(next);
          if (next.total > 0) writeCached(next);
        }
        if (next.refreshing && polls < MAX_POLLS) {
          polls += 1;
          timer = setTimeout(() => void tick(), POLL_MS);
        }
      } catch {
        /* keep whatever is cached */
      }
    };
    void tick();
    return () => {
      cancelled = true;
      if (timer) clearTimeout(timer);
    };
  }, [api]);

  return stats && stats.total > 0 ? stats : null;
}

/** Crawling the official MCP Registry stops at 1,000 pages × 100 servers. */
const MCP_REGISTRY_CAP_COUNT = 100_000;

export function isSourceCapped(source: OnlineDirectorySourceCount): boolean {
  if (typeof source.count !== "number") return false;
  return Boolean(
    source.capped || (source.source === "mcp_registry" && source.count >= MCP_REGISTRY_CAP_COUNT),
  );
}

export function isOnlineStatsCapped(stats: OnlineDirectoryStats): boolean {
  return Boolean(stats.capped || stats.sources.some(isSourceCapped));
}

export const formatOnlineCount = (locale: Locale, n: number, capped?: boolean) =>
  `${n.toLocaleString(locale)}${capped ? "+" : ""}`;

function sourceLabel(locale: Locale, source: OnlineDirectorySourceCount["source"]): string {
  if (source === "modelscope") return translate(locale, "pcOnlineSourceModelScope");
  if (source === "github_community") return translate(locale, "pcOnlineSourceGitHub");
  if (source === "pipedream") return "Pipedream";
  if (source === "composio") return "Composio";
  return "MCP Registry";
}

/** Subtitle of the online market: the intro text plus a clickable total with a per-source popover. */
export function OnlineMarketDesc({
  locale,
  stats,
}: {
  locale: Locale;
  stats: OnlineDirectoryStats | null;
}) {
  const intro = translate(locale, "pcExploreDesc");
  if (!stats) return <>{intro}</>;
  const [before = "", after = ""] = translate(locale, "pcExploreCount").split("{count}");
  return (
    <>
      {intro}
      {before}
      <OnlineMarketStatsLink locale={locale} stats={stats} />
      {after}
    </>
  );
}

export function OnlineMarketStatsLink({
  locale,
  stats,
}: {
  locale: Locale;
  stats: OnlineDirectoryStats;
}) {
  const [open, setOpen] = useState(false);
  const [offsetX, setOffsetX] = useState(0);
  const wrapRef = useRef<HTMLSpanElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const panelId = useId();

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (event.target instanceof Node && wrapRef.current?.contains(event.target)) return;
      setOpen(false);
    };
    // Capture on `window` so Escape closes only the popover, not the dialog that hosts it.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [open]);

  // Clamp the popover horizontally inside the plugin center body (or viewport) on open and resize.
  useLayoutEffect(() => {
    if (!open) return;
    const reposition = () => {
      const panel = panelRef.current;
      const wrap = wrapRef.current;
      if (!panel || !wrap) return;
      const bodyRect = wrap.closest(".bs-plugin-body")?.getBoundingClientRect();
      const minLeft = (bodyRect?.left ?? 0) + 12;
      const maxRight = (bodyRect?.right ?? window.innerWidth) - 12;
      const wrapLeft = wrap.getBoundingClientRect().left;
      const panelW = panel.offsetWidth || 248;
      const desiredLeft = Math.max(minLeft, Math.min(wrapLeft, maxRight - panelW));
      setOffsetX(Math.round(desiredLeft - wrapLeft));
    };
    reposition();
    window.addEventListener("resize", reposition);
    return () => window.removeEventListener("resize", reposition);
  }, [open]);

  const t = (key: Parameters<typeof translate>[1]) => translate(locale, key);
  const updated = stats.updatedAt ? new Date(stats.updatedAt) : null;
  const totalCapped = isOnlineStatsCapped(stats);
  const formattedTotal = formatOnlineCount(locale, stats.total, totalCapped);
  const countLabel = translateVars(locale, "pcExploreCountLink", {
    count: formattedTotal,
  });

  return (
    <span
      ref={wrapRef}
      className="bs-market-count"
      onBlur={(e) => {
        if (!open) return;
        const next = e.relatedTarget as Node | null;
        if (next && !wrapRef.current?.contains(next)) setOpen(false);
      }}
    >
      <button
        type="button"
        className="bs-market-count-link"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        aria-label={`${countLabel} — ${t("pcStatsAria")}`}
        onClick={() => setOpen((v) => !v)}
      >
        {countLabel}
      </button>
      {open && (
        <div
          ref={panelRef}
          id={panelId}
          role="dialog"
          aria-label={t("pcStatsTitle")}
          className="bs-market-count-pop bs-glass-overlay"
          style={{ left: `${offsetX}px` }}
          data-testid="online-stats-popover"
        >
          <div className="bs-market-count-title">{t("pcStatsTitle")}</div>
          <ul className="bs-market-count-list">
            {stats.sources.map((s) => (
              <li key={s.source}>
                <span>{sourceLabel(locale, s.source)}</span>
                <span className="bs-market-count-num" data-source={s.source}>
                  {typeof s.count === "number"
                    ? formatOnlineCount(locale, s.count, isSourceCapped(s))
                    : stats.refreshing
                      ? t("pcStatsPending")
                      : "—"}
                </span>
              </li>
            ))}
            <li className="bs-market-count-total">
              <span>{t("pcStatsTotal")}</span>
              <span className="bs-market-count-num">{formattedTotal}</span>
            </li>
          </ul>
          <p className="bs-market-count-note">
            {t("pcStatsNote")}
            {updated && !Number.isNaN(updated.getTime()) && (
              <>
                {" "}
                {translateVars(locale, "pcStatsUpdatedAt", {
                  time: updated.toLocaleString(locale, { hour12: false }),
                })}
              </>
            )}
          </p>
        </div>
      )}
    </span>
  );
}
