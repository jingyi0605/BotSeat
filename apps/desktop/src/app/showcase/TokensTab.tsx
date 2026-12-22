import { useEffect, useState, type ReactNode } from "react";
import { Play } from "lucide-react";
import { Badge, Button, Card, CardHeader, CountBadge, StatusDot } from "../../components/ui";
import type { ShowcaseTranslate } from "../../i18n/showcase";

const SURFACE_TOKENS = [
  "--bg-canvas",
  "--bg-canvas-elevated",
  "--bg-surface-card",
  "--bg-surface-subtle",
  "--chat-user-bg",
  "--code-block-bg",
  "--accent",
  "--accent-soft",
  "--accent-text",
  "--text-secondary",
  "--diff-add-bg",
  "--diff-del-bg",
] as const;

/** Reads the live computed value of CSS custom properties from :root. */
function useResolvedTokens(names: readonly string[], themeKey: string) {
  const [values, setValues] = useState<Record<string, string>>({});
  useEffect(() => {
    const style = getComputedStyle(document.documentElement);
    setValues(Object.fromEntries(names.map((n) => [n, style.getPropertyValue(n).trim()])));
  }, [names, themeKey]);
  return values;
}

function SectionLabel({ children }: { children: ReactNode }) {
  return (
    <div className="mb-2.5 text-[11px] font-semibold uppercase leading-[14px] tracking-[0.06em] text-[var(--text-tertiary)]">
      {children}
    </div>
  );
}

export function TokensTab({ t, themeKey }: { t: ShowcaseTranslate; themeKey: string }) {
  const resolved = useResolvedTokens(SURFACE_TOKENS, themeKey);
  const [motionOn, setMotionOn] = useState(false);

  return (
    <section aria-label="Tokens and Typography" className="grid grid-cols-1 gap-5 lg:grid-cols-12">
      <Card className="lg:col-span-7">
        <CardHeader title={t("tokensSurfaceHeading")} description={t("tokensSurfaceDesc")} />
        <div className="mt-4 grid grid-cols-2 gap-2.5 sm:grid-cols-3 xl:grid-cols-4">
          {SURFACE_TOKENS.map((name) => (
            <div
              key={name}
              className="overflow-hidden rounded-[12px] bg-[var(--bg-canvas-elevated)]"
              style={{ boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
            >
              <div className="p-1.5 pb-0">
                <div
                  className="h-12 rounded-[8px]"
                  style={{ background: `var(${name})`, boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
                />
              </div>
              <div className="px-2.5 py-2">
                <div className="truncate font-mono text-[11px] leading-[15px] text-[var(--text-primary)]">{name}</div>
                <div className="truncate font-mono text-[10.5px] leading-[14px] text-[var(--text-tertiary)]">
                  {resolved[name] || "—"}
                </div>
              </div>
            </div>
          ))}
        </div>

        <div className="mt-6">
          <SectionLabel>{t("tokensStatusHeading")}</SectionLabel>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-5">
            {(
              [
                ["success", t("toneSuccess")],
                ["warning", t("toneWarning")],
                ["danger", t("toneDanger")],
                ["info", t("toneInfo")],
                ["enterprise", t("toneEnterprise")],
              ] as const
            ).map(([tone, label]) => (
              <div
                key={tone}
                className="flex min-w-0 flex-col gap-2 rounded-[12px] p-2.5"
                style={{ background: `var(--status-${tone}-bg)` }}
              >
                <div className="flex items-center gap-1.5">
                  <StatusDot tone={tone} pulse={tone === "info"} />
                  <span className="text-[12px] font-semibold" style={{ color: `var(--status-${tone}-fg)` }}>
                    {label}
                  </span>
                </div>
                <span className="truncate font-mono text-[10.5px] text-[var(--text-secondary)]">--status-{tone}-*</span>
              </div>
            ))}
          </div>
        </div>
      </Card>

      <Card className="lg:col-span-5">
        <CardHeader title={t("tokensTypeHeading")} />
        <div className="mt-3 divide-y divide-[var(--border-hairline)]">
          {[
            { cls: "text-display tabular-nums", sample: "¥369,400 · 94.7%", meta: "Display · 24/32 · 600 · −0.02em" },
            { cls: "text-h1", sample: "交付目标合同与验收标准", meta: "H1 · 18/26 · 600" },
            { cls: "text-h2", sample: "Outcome Decision & Risk Guard", meta: "H2 · 15/22 · 600" },
            { cls: "text-body", sample: "中英文混排正文，兼顾长时间阅读舒适度与桌面信息效率。", meta: "Body · 14/22 · 400" },
            { cls: "text-body-sm text-[var(--text-secondary)]", sample: "侧边栏、高频按钮、设置分组行与工具时间线。", meta: "Body SM · 13/19 · secondary" },
            { cls: "text-caption text-[var(--text-tertiary)]", sample: "14:29 · 已读 · Timestamp & placeholder", meta: "Caption · 12/17 · tertiary" },
            { cls: "text-code text-[var(--text-secondary)]", sample: "botseat bootstrap --sandbox=none", meta: "Mono · 13/20" },
          ].map((row) => (
            <div key={row.meta} className="flex items-baseline justify-between gap-4 py-2.5">
              <div className={`min-w-0 truncate ${row.cls}`}>{row.sample}</div>
              <div className="shrink-0 font-mono text-[10.5px] text-[var(--text-tertiary)]">{row.meta}</div>
            </div>
          ))}
        </div>
      </Card>

      <Card className="lg:col-span-7">
        <CardHeader title={t("tokensElevationHeading")} description={t("tokensElevationDesc")} />
        <div
          className="mt-4 grid grid-cols-2 gap-4 rounded-[14px] p-5 sm:grid-cols-4"
          style={{ background: "var(--bg-canvas)", boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
        >
          {[
            { name: "--shadow-xs", style: { background: "var(--bg-surface-card)", boxShadow: "var(--shadow-xs), inset 0 0 0 1px var(--border-hairline)" } },
            { name: "--shadow-card", style: { background: "var(--bg-surface-card)", boxShadow: "var(--shadow-card), inset 0 0 0 1px var(--border-subtle)" } },
            { name: "--shadow-floating", className: "bs-glass-floating" },
            { name: "--shadow-overlay", className: "bs-glass-overlay" },
          ].map((tile) => (
            <div key={tile.name} className="flex flex-col items-center gap-2.5">
              <div className={`h-20 w-full rounded-[14px] ${tile.className ?? ""}`} style={tile.style} />
              <span className="font-mono text-[10.5px] text-[var(--text-secondary)]">{tile.name}</span>
            </div>
          ))}
        </div>

        <div className="mt-6">
          <SectionLabel>{t("tokensRadiusHeading")}</SectionLabel>
          <div className="flex flex-wrap items-end gap-3">
            {[
              ["xs", 6],
              ["sm", 8],
              ["md", 12],
              ["lg", 16],
              ["xl", 20],
              ["composer", 22],
            ].map(([name, px]) => (
              <div key={name} className="flex flex-col items-center gap-1.5">
                <div
                  className="h-12 w-12"
                  style={{
                    borderRadius: `var(--radius-${name})`,
                    background: "var(--accent-soft)",
                    boxShadow: "inset 0 0 0 1px var(--border-subtle)",
                  }}
                />
                <span className="font-mono text-[10.5px] text-[var(--text-tertiary)]">
                  {name} · {px}
                </span>
              </div>
            ))}
          </div>
        </div>
      </Card>

      <Card className="lg:col-span-5">
        <CardHeader
          title={t("tokensMotionHeading")}
          description={t("tokensMotionDesc")}
          actions={
            <Button size="sm" variant="secondary" leftIcon={<Play strokeWidth={1.9} />} onClick={() => setMotionOn((v) => !v)}>
              {t("motionPlay")}
            </Button>
          }
        />
        <div className="mt-4 space-y-3">
          {[
            { name: "--ease-standard", ease: "var(--ease-standard)" },
            { name: "--ease-spring", ease: "var(--ease-spring)" },
            { name: "--ease-spring-bouncy", ease: "var(--ease-spring-bouncy)" },
          ].map((curve) => (
            <div key={curve.name}>
              <div className="mb-1.5 font-mono text-[10.5px] text-[var(--text-secondary)]">{curve.name}</div>
              <div
                className="relative h-7 rounded-full p-[3px]"
                style={{ background: "var(--segment-track)", boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
              >
                <div
                  className="h-[22px] w-[22px] rounded-full"
                  style={{
                    background: "var(--accent)",
                    backgroundImage: "var(--accent-sheen)",
                    boxShadow: "var(--shadow-accent)",
                    marginLeft: motionOn ? "calc(100% - 22px)" : 0,
                    transition: `margin-left 640ms ${curve.ease}`,
                  }}
                />
              </div>
            </div>
          ))}
        </div>
        <div className="mt-5 flex flex-wrap items-center gap-2 border-t border-[var(--border-hairline)] pt-4">
          <Badge tone="accent">--accent-soft</Badge>
          <Badge tone="neutral">120ms · 200ms · 280ms · 340ms</Badge>
          <CountBadge count={128} tone="info" />
        </div>
      </Card>
    </section>
  );
}
