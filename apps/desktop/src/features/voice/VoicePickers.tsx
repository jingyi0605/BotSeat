import { useMemo } from "react";
import { ExternalLink } from "lucide-react";
import { Select, type SelectOption, type SelectProps } from "../../components/ui";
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
  variant = "default",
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
  variant?: SelectProps["variant"];
  className?: string;
  ariaLabel?: string;
  onChange: (value: string) => void;
}) {
  const autoText = automaticLabel ?? tVoice(locale, "pickerAuto");
  const defaultVoice = voices.find((item) => item.id === defaultVoiceId);

  const options = useMemo<SelectOption[]>(() => {
    const list: SelectOption[] = [];
    if (allowAutomatic) {
      list.push({
        value: AUTOMATIC_VALUE,
        label: defaultVoiceLabel(autoText, defaultVoice, locale),
      });
    }
    if (value && !voices.some((item) => item.id === value)) {
      list.push({ value, label: value });
    }
    for (const v of voices) {
      list.push({
        value: v.id,
        label: voiceOptionLabel(v, locale),
        keywords: v.id,
      });
    }
    return list;
  }, [allowAutomatic, autoText, defaultVoice, locale, value, voices]);

  const effectiveValue = value || (allowAutomatic ? AUTOMATIC_VALUE : defaultVoiceId);

  return (
    <Select
      aria-label={ariaLabel ?? tVoice(locale, "pickerDefaultVoice")}
      variant={variant}
      className={cn(variant === "default" && "w-[260px] max-w-full", className)}
      value={effectiveValue}
      options={options}
      searchable={voices.length > 8}
      searchPlaceholder={tVoice(locale, "pickerSearchPlaceholder")}
      emptyText={tVoice(locale, "pickerNoMatch")}
      onValueChange={(next) => onChange(next === AUTOMATIC_VALUE ? "" : next)}
    />
  );
}

export function VolcengineVoiceSelect({
  value,
  defaultVoiceId,
  locale,
  automaticLabel,
  variant = "default",
  className,
  ariaLabel,
  onChange,
}: {
  value: string;
  defaultVoiceId: string;
  locale: Locale;
  automaticLabel?: string;
  variant?: SelectProps["variant"];
  className?: string;
  ariaLabel?: string;
  onChange: (value: string) => void;
}) {
  const autoText = automaticLabel ?? tVoice(locale, "pickerAuto");

  const options = useMemo<SelectOption[]>(() => {
    const defaultVoice = VOLCENGINE_VOICES.find((v) => v.id === defaultVoiceId);
    const automaticText = defaultVoiceLabel(autoText, defaultVoice, locale);
    const list: SelectOption[] = [
      {
        value: "",
        label: automaticText,
        keywords: `${tVoice(locale, "pickerAutoHaystack")} ${automaticText}`,
      },
    ];
    if (value && !VOLCENGINE_VOICES.some((v) => v.id === value)) {
      list.push({ value, label: value, group: "Current" });
    }
    for (const groupName of VOLCENGINE_VOICE_GROUPS) {
      const displayGroup =
        locale === "zh-CN" ? (VOLCENGINE_GROUP_ZH[groupName] ?? groupName) : groupName;
      for (const v of VOLCENGINE_VOICES) {
        if (v.group !== groupName) continue;
        const label = volcengineVoiceLabel(v, locale);
        const groupZh = VOLCENGINE_GROUP_ZH[v.group] ?? v.group;
        list.push({
          value: v.id,
          label,
          group: displayGroup,
          keywords: `${v.name} ${v.id} ${v.group} ${groupZh} ${v.gender}`,
        });
      }
    }
    return list;
  }, [autoText, defaultVoiceId, locale, value]);

  return (
    <Select
      aria-label={ariaLabel ?? tVoice(locale, "pickerDefaultVoice")}
      variant={variant}
      className={cn(variant === "default" && "w-[260px] max-w-full", className)}
      contentClassName="w-[280px]"
      align="end"
      value={value}
      options={options}
      searchable
      searchPlaceholder={tVoice(locale, "pickerSearchPlaceholder")}
      emptyText={tVoice(locale, "pickerNoMatch")}
      onValueChange={onChange}
    />
  );
}

export function BotProviderVoiceSelect({
  ttsKind,
  value,
  defaultVoiceId,
  locale,
  variant = "default",
  className,
  onChange,
}: {
  ttsKind: "volcengine" | "deepgram" | "gemini" | "managed";
  value: string;
  defaultVoiceId: string;
  locale: Locale;
  variant?: SelectProps["variant"];
  className?: string;
  onChange: (value: string) => void;
}) {
  const automaticLabel = tVoice(locale, "pickerServerDefault");
  if (ttsKind === "volcengine") {
    return (
      <VolcengineVoiceSelect
        automaticLabel={automaticLabel}
        variant={variant}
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
      variant={variant}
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
