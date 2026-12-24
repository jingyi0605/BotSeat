import { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, ExternalLink, Search } from "lucide-react";
import { tVoice } from "../../i18n/voice";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";
import type { VoiceLocalModelVoice } from "../../lib/types";
import {
  DEEPGRAM_VOICES,
  defaultVoiceLabel,
  GEMINI_VOICES,
  MANAGED_KOKORO_VOICES,
  type SimpleVoiceOption,
  VOLCENGINE_GROUP_ZH,
  VOLCENGINE_VOICE_GROUPS,
  VOLCENGINE_VOICES,
  voiceOptionLabel,
  volcengineVoiceLabel,
} from "../../lib/voice-catalog";

const KEY_PAGES = {
  volcengine: "https://console.volcengine.com/speech/new/setting/apikeys?projectName=default",
  deepgram: "https://console.deepgram.com/signup?jump=keys",
  gemini: "https://aistudio.google.com/apikey",
  openai: "https://platform.openai.com/api-keys",
} as const;

export function VoiceKeyLink({
  provider,
  locale,
}: {
  provider: keyof typeof KEY_PAGES;
  locale: Locale;
}) {
  return (
    <a
      className="inline-flex items-center gap-1 text-[12px] text-[var(--accent)] hover:underline underline-offset-2"
      href={KEY_PAGES[provider]}
      rel="noopener noreferrer"
      target="_blank"
    >
      {tVoice(locale, "pickerGetKey")}
      <ExternalLink className="size-3" strokeWidth={1.75} />
    </a>
  );
}

const AUTOMATIC_VALUE = "__automatic__";

export function ProviderVoiceSelect({
  value,
  defaultVoiceId,
  voices,
  locale,
  allowAutomatic = true,
  automaticLabel,
  className,
  ariaLabel,
  onChange,
}: {
  value: string;
  defaultVoiceId: string;
  voices: readonly (SimpleVoiceOption | VoiceLocalModelVoice)[];
  locale: Locale;
  allowAutomatic?: boolean;
  automaticLabel?: string;
  className?: string;
  ariaLabel?: string;
  onChange: (value: string) => void;
}) {
  const autoText = automaticLabel ?? tVoice(locale, "pickerAuto");
  const options = useMemo(() => {
    const list = voices.map((v) => ({
      id: v.id,
      label: voiceOptionLabel(v, locale),
    }));
    if (value && !list.some((item) => item.id === value)) {
      list.unshift({ id: value, label: value });
    }
    return list;
  }, [locale, value, voices]);

  const effectiveValue = value || (allowAutomatic ? AUTOMATIC_VALUE : defaultVoiceId);
  const defaultVoice = voices.find((item) => item.id === defaultVoiceId);

  return (
    <select
      aria-label={ariaLabel ?? tVoice(locale, "pickerDefaultVoice")}
      className={cn("bs-settings-select w-[260px] max-w-full", className)}
      value={effectiveValue}
      onChange={(event) => onChange(event.target.value === AUTOMATIC_VALUE ? "" : event.target.value)}
    >
      {allowAutomatic ? (
        <option value={AUTOMATIC_VALUE}>{defaultVoiceLabel(autoText, defaultVoice, locale)}</option>
      ) : null}
      {options.map((opt) => (
        <option key={opt.id} value={opt.id}>
          {opt.label}
        </option>
      ))}
    </select>
  );
}

interface VolcOption {
  value: string;
  label: string;
  group: string;
  haystack: string;
}

export function VolcengineVoiceSelect({
  value,
  defaultVoiceId,
  locale,
  automaticLabel,
  className,
  ariaLabel,
  onChange,
}: {
  value: string;
  defaultVoiceId: string;
  locale: Locale;
  automaticLabel?: string;
  className?: string;
  ariaLabel?: string;
  onChange: (value: string) => void;
}) {
  const autoText = automaticLabel ?? tVoice(locale, "pickerAuto");
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const containerRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    const timer = window.setTimeout(() => searchRef.current?.focus(), 20);
    const onOutside = (event: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(event.target as Node)) {
        setOpen(false);
        setQuery("");
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
        setQuery("");
      }
    };
    document.addEventListener("mousedown", onOutside);
    window.addEventListener("keydown", onKey);
    return () => {
      window.clearTimeout(timer);
      document.removeEventListener("mousedown", onOutside);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const options = useMemo<VolcOption[]>(() => {
    const defaultVoice = VOLCENGINE_VOICES.find((v) => v.id === defaultVoiceId);
    const automaticText = defaultVoiceLabel(autoText, defaultVoice, locale);
    const list: VolcOption[] = [
      {
        value: "",
        label: automaticText,
        group: "",
        haystack: `${tVoice(locale, "pickerAutoHaystack")} ${automaticText}`.toLowerCase(),
      },
    ];
    if (value && !VOLCENGINE_VOICES.some((v) => v.id === value)) {
      list.push({ value, label: value, group: "Current", haystack: value.toLowerCase() });
    }
    for (const v of VOLCENGINE_VOICES) {
      const label = volcengineVoiceLabel(v, locale);
      const groupZh = VOLCENGINE_GROUP_ZH[v.group] ?? v.group;
      list.push({
        value: v.id,
        label,
        group: v.group,
        haystack: `${label} ${v.name} ${v.id} ${v.group} ${groupZh} ${v.gender}`.toLowerCase(),
      });
    }
    return list;
  }, [autoText, defaultVoiceId, locale, value]);

  const filtered = useMemo(() => {
    const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return terms.length === 0
      ? options
      : options.filter((opt) => terms.every((term) => opt.haystack.includes(term)));
  }, [options, query]);

  const groups = useMemo(() => {
    const names = ["", "Current", ...VOLCENGINE_VOICE_GROUPS];
    return names
      .map((name) => ({ name, items: filtered.filter((opt) => opt.group === name) }))
      .filter((g) => g.items.length > 0);
  }, [filtered]);

  const selected = options.find((opt) => opt.value === value);

  return (
    <div className="relative" ref={containerRef}>
      <button
        type="button"
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-label={ariaLabel ?? tVoice(locale, "pickerDefaultVoice")}
        className={cn(
          "bs-settings-select flex w-[260px] max-w-full items-center justify-between gap-2 text-left",
          className,
        )}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="truncate">{selected?.label ?? value}</span>
        <ChevronDown className="size-3.5 shrink-0 opacity-60" strokeWidth={1.75} />
      </button>
      {open ? (
        <div
          role="listbox"
          className="absolute right-0 z-50 mt-1.5 w-[280px] rounded-[12px] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1.5 shadow-[var(--shadow-popover)]"
        >
          <div className="relative mb-1">
            <Search
              className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-[var(--text-tertiary)]"
              strokeWidth={1.75}
            />
            <input
              ref={searchRef}
              type="text"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={tVoice(locale, "pickerSearchPlaceholder")}
              className="bs-settings-input w-full pl-8"
            />
          </div>
          <div className="max-h-[260px] overflow-y-auto overscroll-contain">
            {filtered.length === 0 ? (
              <div className="px-2 py-5 text-center text-[12px] text-[var(--text-tertiary)]">
                {tVoice(locale, "pickerNoMatch")}
              </div>
            ) : (
              groups.map((group) => (
                <div key={group.name || "auto"} role="group">
                  {group.name ? (
                    <div className="px-2 py-1 text-[11px] font-medium text-[var(--text-tertiary)]">
                      {locale === "zh-CN" ? (VOLCENGINE_GROUP_ZH[group.name] ?? group.name) : group.name}
                    </div>
                  ) : null}
                  {group.items.map((opt) => (
                    <button
                      key={opt.value || "auto"}
                      type="button"
                      role="option"
                      aria-selected={opt.value === value}
                      className={cn(
                        "flex w-full items-center justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left text-[12.5px] transition-colors",
                        opt.value === value
                          ? "bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium"
                          : "text-[var(--text-primary)] hover:bg-[var(--bg-surface-subtle)]",
                      )}
                      onClick={() => {
                        onChange(opt.value);
                        setOpen(false);
                        setQuery("");
                      }}
                    >
                      <span className="truncate">{opt.label}</span>
                      {opt.value === value ? <Check className="size-3.5 shrink-0" /> : null}
                    </button>
                  ))}
                </div>
              ))
            )}
          </div>
        </div>
      ) : null}
    </div>
  );
}

export function BotProviderVoiceSelect({
  ttsKind,
  value,
  defaultVoiceId,
  locale,
  className,
  onChange,
}: {
  ttsKind: "volcengine" | "deepgram" | "gemini" | "managed";
  value: string;
  defaultVoiceId: string;
  locale: Locale;
  className?: string;
  onChange: (value: string) => void;
}) {
  const automaticLabel = tVoice(locale, "pickerServerDefault");
  if (ttsKind === "volcengine") {
    return (
      <VolcengineVoiceSelect
        automaticLabel={automaticLabel}
        className={className}
        defaultVoiceId={defaultVoiceId}
        locale={locale}
        onChange={onChange}
        value={value}
      />
    );
  }
  return (
    <ProviderVoiceSelect
      automaticLabel={automaticLabel}
      className={className}
      defaultVoiceId={defaultVoiceId}
      locale={locale}
      onChange={onChange}
      value={value}
      voices={
        ttsKind === "managed"
          ? MANAGED_KOKORO_VOICES
          : ttsKind === "gemini"
            ? GEMINI_VOICES
            : DEEPGRAM_VOICES
      }
    />
  );
}
