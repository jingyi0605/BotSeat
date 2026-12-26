import { useMemo } from "react";
import { ExternalLink } from "lucide-react";
import { Select, type SelectOption, type SelectProps } from "../../components/ui";
import { tVoice } from "../../i18n/voice";
import { cn } from "../../lib/cn";
import { hostBridge, type HostBridge } from "../../lib/host-bridge";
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
  volcengineVoiceLabel,
  voiceOptionLabel,
} from "../../lib/voice-catalog";

type KeyPortalProvider = "volcengine" | "deepgram" | "gemini" | "openai";

function resolveKeyPortalUrl(provider: KeyPortalProvider): string {
  switch (provider) {
    case "volcengine":
      return "https://console.volcengine.com/speech/new/setting/apikeys?projectName=default";
    case "deepgram":
      return "https://console.deepgram.com/signup?jump=keys";
    case "gemini":
      return "https://aistudio.google.com/apikey";
    case "openai":
      return "https://platform.openai.com/api-keys";
  }
}

export function VoiceKeyLink({
  provider,
  locale,
  bridge,
}: {
  provider: KeyPortalProvider;
  locale: Locale;
  bridge?: Pick<HostBridge, "openExternalUrl"> | null;
}) {
  const url = resolveKeyPortalUrl(provider);
  const openExternalUrl = bridge?.openExternalUrl ?? hostBridge.openExternalUrl;
  return (
    <a
      href={url}
      target="_blank"
      rel="noopener noreferrer"
      onClick={(ev) => {
        if (!openExternalUrl) return;
        ev.preventDefault();
        void openExternalUrl(url);
      }}
      className="inline-flex items-center gap-1 text-[12px] text-[var(--accent)] underline-offset-2 hover:underline"
    >
      {tVoice(locale, "pickerGetKey")}
      <ExternalLink className="size-3" strokeWidth={1.75} />
    </a>
  );
}

const AUTO_SENTINEL = "__automatic__";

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
  const autoCaption = automaticLabel ?? tVoice(locale, "pickerAuto");

  const selectItems = useMemo<SelectOption[]>(() => {
    const items: SelectOption[] = [];
    const fallbackEntry = voices.find((candidate) => candidate.id === defaultVoiceId);

    if (allowAutomatic) {
      items.push({
        value: AUTO_SENTINEL,
        label: defaultVoiceLabel(autoCaption, fallbackEntry, locale),
      });
    }

    const hasExplicitValue = value.length > 0 && voices.some((candidate) => candidate.id === value);
    if (value.length > 0 && !hasExplicitValue) {
      items.push({ value, label: value });
    }

    for (const candidate of voices) {
      items.push({
        value: candidate.id,
        label: voiceOptionLabel(candidate, locale),
        keywords: candidate.id,
      });
    }
    return items;
  }, [allowAutomatic, autoCaption, defaultVoiceId, locale, value, voices]);

  const currentSelection = value.length > 0 ? value : allowAutomatic ? AUTO_SENTINEL : defaultVoiceId;
  const handleSelect = (picked: string) => {
    onChange(picked === AUTO_SENTINEL ? "" : picked);
  };

  return (
    <Select
      aria-label={ariaLabel ?? tVoice(locale, "pickerDefaultVoice")}
      variant={variant}
      className={cn(variant === "default" && "w-[260px] max-w-full", className)}
      value={currentSelection}
      options={selectItems}
      searchable={voices.length > 8}
      searchPlaceholder={tVoice(locale, "pickerSearchPlaceholder")}
      emptyText={tVoice(locale, "pickerNoMatch")}
      onValueChange={handleSelect}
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
  const autoCaption = automaticLabel ?? tVoice(locale, "pickerAuto");

  const groupedOptions = useMemo<SelectOption[]>(() => {
    const fallbackEntry = VOLCENGINE_VOICES.find((entry) => entry.id === defaultVoiceId);
    const autoLabel = defaultVoiceLabel(autoCaption, fallbackEntry, locale);

    const rows: SelectOption[] = [
      {
        value: "",
        label: autoLabel,
        keywords: `${tVoice(locale, "pickerAutoHaystack")} ${autoLabel}`,
      },
    ];

    if (value && !VOLCENGINE_VOICES.some((entry) => entry.id === value)) {
      rows.push({ value, label: value, group: "Current" });
    }

    const byGroup = new Map<string, typeof VOLCENGINE_VOICES[number][]>();
    for (const entry of VOLCENGINE_VOICES) {
      const bucket = byGroup.get(entry.group);
      if (bucket) bucket.push(entry);
      else byGroup.set(entry.group, [entry]);
    }

    for (const category of VOLCENGINE_VOICE_GROUPS) {
      const entries = byGroup.get(category);
      if (!entries) continue;
      const localizedGroup =
        locale === "zh-CN" ? (VOLCENGINE_GROUP_ZH[category] ?? category) : category;
      const zhKeyword = VOLCENGINE_GROUP_ZH[category] ?? category;

      for (const entry of entries) {
        rows.push({
          value: entry.id,
          label: volcengineVoiceLabel(entry, locale),
          group: localizedGroup,
          keywords: `${entry.name} ${entry.id} ${entry.group} ${zhKeyword} ${entry.gender}`,
        });
      }
    }

    return rows;
  }, [autoCaption, defaultVoiceId, locale, value]);

  return (
    <Select
      aria-label={ariaLabel ?? tVoice(locale, "pickerDefaultVoice")}
      variant={variant}
      className={cn(variant === "default" && "w-[260px] max-w-full", className)}
      contentClassName="w-[280px]"
      align="end"
      value={value}
      options={groupedOptions}
      searchable
      searchPlaceholder={tVoice(locale, "pickerSearchPlaceholder")}
      emptyText={tVoice(locale, "pickerNoMatch")}
      onValueChange={onChange}
    />
  );
}

const SIMPLE_VOICE_LISTS = {
  managed: MANAGED_KOKORO_VOICES,
  gemini: GEMINI_VOICES,
  deepgram: DEEPGRAM_VOICES,
} as const;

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
  const defaultLabel = tVoice(locale, "pickerServerDefault");
  if (ttsKind === "volcengine") {
    return (
      <VolcengineVoiceSelect
        automaticLabel={defaultLabel}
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
      automaticLabel={defaultLabel}
      variant={variant}
      className={className}
      defaultVoiceId={defaultVoiceId}
      locale={locale}
      onChange={onChange}
      value={value}
      voices={SIMPLE_VOICE_LISTS[ttsKind]}
    />
  );
}
