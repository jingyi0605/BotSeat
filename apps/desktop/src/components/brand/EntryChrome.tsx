import type { ReactNode } from "react";
import { Languages, Monitor, Moon, Sun } from "lucide-react";
import { IconButton } from "../ui/Button";
import { translate, translateVars } from "../../i18n";
import type { AppearanceMode, Locale } from "../../lib/theme";

export interface EntryChromeProps {
  locale: Locale;
  appearance: AppearanceMode;
  desktopHost: boolean;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  leading?: ReactNode;
  trailing?: ReactNode;
  className: string;
  children: ReactNode;
}

export interface EntryControlsProps {
  locale: Locale;
  appearance: AppearanceMode;
  onChangeLocale: (locale: Locale) => void;
  onChangeAppearance: (appearance: AppearanceMode) => void;
  className?: string;
}

const appearanceModes = {
  dark: { icon: Moon, label: "entryThemeDark", next: "light" },
  light: { icon: Sun, label: "entryThemeLight", next: "system" },
  system: { icon: Monitor, label: "entryThemeAuto", next: "dark" },
} as const;

/** Appearance + language toggles shared by the page header and the sign-in sheet. */
export function EntryControls({
  locale,
  appearance,
  onChangeLocale,
  onChangeAppearance,
  className,
}: EntryControlsProps) {
  const { icon: ThemeIcon, label, next } = appearanceModes[appearance];
  return (
    <div className={`flex items-center gap-1.5 ${className ?? ""}`}>
      <IconButton
        label={translateVars(locale, "toggleAppearance", {
          current: translate(locale, label),
          next: translate(locale, appearanceModes[next].label),
        })}
        variant="glass"
        size="sm"
        onClick={() => onChangeAppearance(next)}
      >
        <ThemeIcon strokeWidth={1.75} />
      </IconButton>
      <IconButton
        label={translate(locale, "toggleLanguage")}
        variant="glass"
        size="sm"
        onClick={() => onChangeLocale(locale === "zh-CN" ? "en-US" : "zh-CN")}
      >
        <Languages strokeWidth={1.75} />
      </IconButton>
    </div>
  );
}

/** Shared page frame for the entry and onboarding surfaces: top chrome + content. */
export function EntryChrome({
  locale,
  appearance,
  desktopHost,
  onChangeLocale,
  onChangeAppearance,
  leading,
  trailing,
  className,
  children,
}: EntryChromeProps) {
  return (
    <div
      className={`bs-app-viewport ${className}`}
      style={{
        background: desktopHost ? "transparent" : "var(--wallpaper)",
        backgroundAttachment: "fixed",
      }}
    >
      <header data-tauri-drag-region={desktopHost ? "" : undefined} className="bs-entry-header">
        <div className="flex items-center gap-2.5 min-w-0">{leading}</div>
        <div className="bs-entry-header-controls">
          {trailing}
          <EntryControls
            locale={locale}
            appearance={appearance}
            onChangeLocale={onChangeLocale}
            onChangeAppearance={onChangeAppearance}
          />
        </div>
      </header>
      {children}
    </div>
  );
}
