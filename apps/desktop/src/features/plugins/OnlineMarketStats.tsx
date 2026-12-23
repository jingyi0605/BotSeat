import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { translate, translateVars } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { OnlineDirectorySourceCount, OnlineDirectoryStats } from "../../lib/types";

const STORAGE_KEY = "botseat.onlineDirectoryStats.v1";
/** While the server recounts in the background, ask again this often. */
const POLL_MS = 5000;
/** Give up polling after about five minutes; the next visit asks again. */
const MAX_POLLS = 60;

function readCached(): OnlineDirectoryStats | null {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<OnlineDirectoryStats>;
    if (typeof parsed.total !== "number" || !Array.isArray(parsed.sources)) return null;
    return {
      total: parsed.total,
      sources: parsed.sources,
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

const formatCount = (locale: Locale, n: number) => n.toLocaleString(locale);

function sourceLabel(locale: Locale, source: OnlineDirectorySourceCount["source"]): string {
  if (source === "modelscope") return translate(locale, "pcOnlineSourceModelScope");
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
  const [alignEnd, setAlignEnd] = useState(false);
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

  // Flip to the right edge when the panel would overflow the viewport.
  useLayoutEffect(() => {
    if (!open) return;
    const panel = panelRef.current;
    const wrap = wrapRef.current;
    if (!panel || !wrap) return;
    const left = wrap.getBoundingClientRect().left;
    setAlignEnd(left + panel.offsetWidth > window.innerWidth - 12);
  }, [open]);

  const t = (key: Parameters<typeof translate>[1]) => translate(locale, key);
  const updated = stats.updatedAt ? new Date(stats.updatedAt) : null;

  return (
    <span ref={wrapRef} className="bs-plugin-stats">
      <button
        type="button"
        className="bs-plugin-stats-link"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        aria-label={`${formatCount(locale, stats.total)} — ${t("pcStatsAria")}`}
        onClick={() => setOpen((v) => !v)}
      >
        {formatCount(locale, stats.total)}
      </button>
      {open && (
        <div
          ref={panelRef}
          id={panelId}
          role="dialog"
          aria-label={t("pcStatsTitle")}
          className="bs-plugin-stats-pop bs-glass-overlay"
          data-align={alignEnd ? "end" : "start"}
          data-testid="online-stats-popover"
        >
          <div className="bs-plugin-stats-title">{t("pcStatsTitle")}</div>
          <ul className="bs-plugin-stats-list">
            {stats.sources.map((s) => (
              <li key={s.source}>
                <span>{sourceLabel(locale, s.source)}</span>
                <span className="bs-plugin-stats-num" data-source={s.source}>
                  {s.count === null ? t("pcStatsPending") : formatCount(locale, s.count)}
                </span>
              </li>
            ))}
            <li className="bs-plugin-stats-total">
              <span>{t("pcStatsTotal")}</span>
              <span className="bs-plugin-stats-num">{formatCount(locale, stats.total)}</span>
            </li>
          </ul>
          <p className="bs-plugin-stats-note">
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
