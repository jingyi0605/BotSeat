import { useEffect, useLayoutEffect, useState } from "react";
import { Blocks, Droplets, LayoutPanelLeft, Moon, Palette, Square, Sun } from "lucide-react";
import { Badge, SegmentedControl, Tooltip, TooltipProvider } from "../components/ui";
import {
  applyGlassCapabilitiesToDocument,
  getGlassCapabilities,
  isTauriDesktop,
  setNativeGlassEnabled,
  setNativeTheme,
  type GlassCapabilities,
} from "../lib/glass";
import {
  applyThemeToDocument,
  DEFAULT_THEME_STATE,
  type AccentColor,
  type Locale,
  type ThemeState,
} from "../lib/theme";
import { tShowcase, type ShowcaseMessageKey } from "../i18n/showcase";
import { WorkspaceTab } from "./showcase/WorkspaceTab";
import { TokensTab } from "./showcase/TokensTab";
import { ComponentsTab } from "./showcase/ComponentsTab";

type ShowcaseTab = "workspace" | "tokens" | "components";

const ACCENTS: { value: AccentColor; key: ShowcaseMessageKey }[] = [
  { value: "black", key: "accentBlack" },
  { value: "blue", key: "accentBlue" },
  { value: "purple", key: "accentPurple" },
  { value: "green", key: "accentGreen" },
];

export function DesignShowcase() {
  const [theme, setTheme] = useState<ThemeState>(DEFAULT_THEME_STATE);
  const [activeTab, setActiveTab] = useState<ShowcaseTab>("workspace");
  const [hostCaps, setHostCaps] = useState<GlassCapabilities | null>(null);
  const desktopHost = isTauriDesktop();

  useLayoutEffect(() => {
    applyThemeToDocument(theme);
    if (typeof document !== "undefined") {
      document.documentElement.dataset.hostMode = desktopHost ? "desktop" : "web";
      if (hostCaps) {
        document.documentElement.dataset.platform = hostCaps.platform;
      }
    }
  }, [theme, desktopHost, hostCaps]);

  useEffect(() => {
    if (!desktopHost) {
      return;
    }
    let cancelled = false;
    void getGlassCapabilities().then((caps) => {
      if (cancelled) return;
      setHostCaps(caps);
      applyGlassCapabilitiesToDocument(caps);
      setTheme((prev) => ({
        ...prev,
        glassDisabled: caps.nativeGlassDisabled || caps.reduceTransparency,
        glassBackend: caps.backend,
      }));
    });
    return () => {
      cancelled = true;
    };
  }, [desktopHost]);

  const t = (key: ShowcaseMessageKey) => tShowcase(theme.locale, key);

  const backendBadgeLabel = !desktopHost
    ? theme.glassDisabled
      ? "Web · Solid"
      : "Web · CSS Glass"
    : hostCaps?.reduceTransparency
      ? "System Reduce Transparency"
      : theme.glassDisabled
        ? "Native · Solid"
        : hostCaps?.backend === "liquid-glass"
          ? `macOS ${hostCaps.osMajorVersion} · NSGlassEffectView`
          : hostCaps?.backend === "visual-effect"
            ? `macOS ${hostCaps.osMajorVersion} · VisualEffect`
            : hostCaps?.backend === "mica"
              ? "Win11 · Mica"
              : "Desktop · Fallback";

  return (
    <TooltipProvider>
      <div
        className="relative h-full w-full overflow-y-auto overscroll-contain"
        style={{
          background:
            desktopHost && !theme.glassDisabled ? "transparent" : "var(--wallpaper)",
          backgroundAttachment: "fixed",
        }}
      >
        {/* Floating liquid glass control bar */}
        <header
          data-tauri-drag-region={desktopHost ? "" : undefined}
          className={`sticky top-0 z-[var(--z-sticky)] px-3 md:px-6 ${desktopHost ? "pt-9" : "pt-3"}`}
        >
          <div className="bs-glass-floating mx-auto flex max-w-[1460px] flex-wrap items-center gap-x-3 gap-y-2 rounded-[18px] py-2 pl-2.5 pr-2.5">
            <div className="flex min-w-0 items-center gap-2.5 pr-1">
              <span
                aria-hidden="true"
                className="inline-flex h-[30px] w-[30px] shrink-0 items-center justify-center rounded-[9px] text-[14px] font-semibold tracking-[-0.02em] text-[var(--accent-fg)]"
                style={{
                  backgroundColor: "var(--accent)",
                  backgroundImage: "var(--accent-sheen)",
                  boxShadow: "var(--shadow-accent)",
                }}
              >
                B
              </span>
              <div className="min-w-0">
                <h1 className="truncate text-[13.5px] font-semibold leading-[18px] tracking-[-0.01em] text-[var(--text-primary)]">
                  {t("title")}
                </h1>
                <p className="truncate text-[11px] leading-[14px] text-[var(--text-tertiary)]">{t("subtitle")}</p>
              </div>
              <Badge
                size="sm"
                tone={
                  hostCaps?.reduceTransparency
                    ? "warning"
                    : !theme.glassDisabled && hostCaps?.backend === "liquid-glass"
                      ? "success"
                      : "neutral"
                }
                dot
              >
                {backendBadgeLabel}
              </Badge>
            </div>

            <SegmentedControl<ShowcaseTab>
              ariaLabel="Showcase view"
              size="sm"
              value={activeTab}
              onChange={setActiveTab}
              className="xl:mx-auto"
              options={[
                { value: "workspace", label: t("tabWorkspace"), icon: <LayoutPanelLeft strokeWidth={1.75} /> },
                { value: "tokens", label: t("tabTokens"), icon: <Palette strokeWidth={1.75} /> },
                { value: "components", label: t("tabComponents"), icon: <Blocks strokeWidth={1.75} /> },
              ]}
            />

            <div className="ml-auto flex flex-wrap items-center gap-2 xl:ml-0">
              <SegmentedControl<"light" | "dark">
                ariaLabel="Appearance"
                size="xs"
                value={theme.appearance === "dark" ? "dark" : "light"}
                onChange={(appearance) => {
                  setTheme((prev) => ({ ...prev, appearance }));
                  void setNativeTheme(appearance);
                }}
                options={[
                  { value: "light", label: t("themeLight"), icon: <Sun strokeWidth={1.75} /> },
                  { value: "dark", label: t("themeDark"), icon: <Moon strokeWidth={1.75} /> },
                ]}
              />

              <AccentPicker
                label={t("accentLabel")}
                value={theme.accent}
                onChange={(accent) => setTheme((prev) => ({ ...prev, accent }))}
                labelFor={(key) => t(key)}
              />

              <SegmentedControl<"liquid" | "solid">
                ariaLabel="Glass mode"
                size="xs"
                value={theme.glassDisabled ? "solid" : "liquid"}
                onChange={(mode) => {
                  const enabled = mode === "liquid";
                  setTheme((prev) => ({
                    ...prev,
                    glassDisabled: !enabled,
                    glassBackend: enabled ? "liquid-glass" : "css-fallback",
                  }));
                  void setNativeGlassEnabled(enabled).then((caps) => {
                    if (desktopHost) {
                      setHostCaps(caps);
                      applyGlassCapabilitiesToDocument(caps);
                      setTheme((prev) => ({
                        ...prev,
                        glassDisabled: caps.nativeGlassDisabled || caps.reduceTransparency,
                        glassBackend: caps.backend,
                      }));
                    }
                  });
                }}
                options={[
                  { value: "liquid", label: t("glassLiquid"), icon: <Droplets strokeWidth={1.75} /> },
                  { value: "solid", label: t("glassSolid"), icon: <Square strokeWidth={1.75} /> },
                ]}
              />

              <SegmentedControl<Locale>
                ariaLabel="Language"
                size="xs"
                value={theme.locale}
                onChange={(locale) => setTheme((prev) => ({ ...prev, locale }))}
                options={[
                  { value: "zh-CN", label: "中文" },
                  { value: "en-US", label: "EN" },
                ]}
              />
            </div>
          </div>
        </header>

        <main className="mx-auto w-full max-w-[1460px] px-3 pb-16 pt-5 md:px-6 md:pt-7">
          {activeTab === "workspace" && <WorkspaceTab t={t} />}
          {activeTab === "tokens" && <TokensTab t={t} themeKey={`${theme.appearance}-${theme.accent}-${theme.glassDisabled}`} />}
          {activeTab === "components" && <ComponentsTab t={t} />}
        </main>
      </div>
    </TooltipProvider>
  );
}

interface AccentPickerProps {
  label: string;
  value: AccentColor;
  onChange: (accent: AccentColor) => void;
  labelFor: (key: ShowcaseMessageKey) => string;
}

/** Four liquid colour drops; the selected one wears a concentric accent ring. */
function AccentPicker({ label, value, onChange, labelFor }: AccentPickerProps) {
  const index = ACCENTS.findIndex((a) => a.value === value);
  const move = (delta: number) => onChange(ACCENTS[(index + delta + ACCENTS.length) % ACCENTS.length].value);
  return (
    <div
      role="radiogroup"
      aria-label={label}
      className="inline-flex h-[28px] items-center gap-1 rounded-[9px] px-1.5"
      style={{ background: "var(--segment-track)", boxShadow: "inset 0 0 0 1px var(--border-hairline)" }}
      onKeyDown={(event) => {
        if (event.key === "ArrowRight" || event.key === "ArrowDown") {
          event.preventDefault();
          move(1);
        } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
          event.preventDefault();
          move(-1);
        }
      }}
    >
      {ACCENTS.map((accent) => {
        const selected = accent.value === value;
        return (
          <Tooltip key={accent.value} content={labelFor(accent.key)} side="bottom">
            <button
              type="button"
              role="radio"
              aria-checked={selected}
              aria-label={labelFor(accent.key)}
              tabIndex={selected ? 0 : -1}
              onClick={() => onChange(accent.value)}
              className="group relative inline-flex h-5 w-5 cursor-pointer items-center justify-center rounded-full outline-none focus-visible:shadow-[var(--shadow-focus)]"
            >
              <span
                aria-hidden="true"
                className="block h-[14px] w-[14px] rounded-full transition-transform duration-[var(--duration-normal)] ease-[var(--ease-spring)] group-hover:scale-110 group-active:scale-95"
                style={{
                  backgroundColor: `var(--swatch-${accent.value})`,
                  backgroundImage: "linear-gradient(180deg, rgba(255,255,255,0.28), rgba(255,255,255,0) 60%)",
                  boxShadow: selected
                    ? "0 0 0 2px var(--bg-canvas-elevated), 0 0 0 3.5px var(--swatch-" + accent.value + ")"
                    : "inset 0 0 0 0.5px var(--border-strong)",
                }}
              />
            </button>
          </Tooltip>
        );
      })}
    </div>
  );
}
