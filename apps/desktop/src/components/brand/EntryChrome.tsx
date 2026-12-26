import type { ReactNode } from "react";
import { Languages, Moon, Sun } from "lucide-react";
import { Button, IconButton } from "../ui/Button";
import { translate, type AppMessageKey } from "../../i18n";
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

/** Appearance + language toggles shared by the page header and the sign-in sheet. */
export function EntryControls({
  locale,
  appearance,
  onChangeLocale,
  onChangeAppearance,
  className,
}: EntryControlsProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const isDark = appearance === "dark";
  return (
    <div className={`flex items-center gap-1.5 ${className ?? ""}`}>
      <IconButton
        label={t("toggleAppearance")}
        variant="glass"
        size="sm"
        onClick={() => onChangeAppearance(isDark ? "light" : "dark")}
      >
        {isDark ? <Sun strokeWidth={1.75} /> : <Moon strokeWidth={1.75} />}
      </IconButton>
      <Button
        variant="glass"
        size="xs"
        aria-label={t("toggleLanguage")}
        leftIcon={<Languages strokeWidth={1.75} />}
        onClick={() => onChangeLocale(locale === "zh-CN" ? "en-US" : "zh-CN")}
      >
        {locale === "zh-CN" ? "EN" : "中文"}
      </Button>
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
