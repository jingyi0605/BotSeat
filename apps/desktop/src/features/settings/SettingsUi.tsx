import type { ReactNode } from "react";
import { CircleHelp, Construction } from "lucide-react";
import { Badge, Tooltip } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import { cn } from "../../lib/cn";
import type { Locale } from "../../lib/theme";

export function SettingsHeading({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <h2
      className={cn(
        "mb-5 px-1 font-[var(--bs-font-display)] text-[18px] font-semibold leading-6 tracking-[-0.018em] text-[var(--text-primary)]",
        className,
      )}
    >
      {children}
    </h2>
  );
}

export function SettingsIntro({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <p
      className={cn(
        "-mt-3 mb-5 px-1 text-[12.5px] leading-5 text-[var(--text-secondary)]",
        className,
      )}
    >
      {children}
    </p>
  );
}

export function SectionLabel({
  children,
  action,
  className,
}: {
  children: ReactNode;
  action?: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "mb-2 mt-6 flex items-center justify-between gap-2 px-1 first:mt-0",
        className,
      )}
    >
      <h3 className="text-[12px] font-medium leading-4 text-[var(--text-tertiary)]">
        {children}
      </h3>
      {action}
    </div>
  );
}

export function SettingsGroup({
  children,
  className,
  testId,
}: {
  children: ReactNode;
  className?: string;
  testId?: string;
}) {
  return (
    <div data-testid={testId} className={cn("bs-settings-group", className)}>
      {children}
    </div>
  );
}

/**
 * Consistent annotation badge for migrated settings options whose local
 * backend endpoint or Tauri desktop host capability is not yet implemented.
 */
export function UnimplementedBadge({
  locale,
  reasonKey,
}: {
  locale: Locale;
  reasonKey?: AppMessageKey;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const title = reasonKey ? t(reasonKey) : t("settingsUnimplementedBadge");
  return (
    <Badge
      tone="warning"
      size="sm"
      icon={<Construction strokeWidth={1.75} />}
      title={title}
      data-unimplemented="true"
    >
      {t("settingsUnimplementedBadge")}
    </Badge>
  );
}

export function SettingsRow({
  title,
  tip,
  description,
  control,
  unimplemented,
  unimplementedReasonKey,
  locale,
  stackControl = false,
  anchor,
  className,
}: {
  title: ReactNode;
  tip?: ReactNode;
  description?: ReactNode;
  control?: ReactNode;
  unimplemented?: boolean;
  unimplementedReasonKey?: AppMessageKey;
  locale?: Locale;
  stackControl?: boolean;
  anchor?: string;
  className?: string;
}) {
  const reasonText =
    unimplemented && locale && unimplementedReasonKey
      ? translate(locale, unimplementedReasonKey)
      : null;
  return (
    <div
      className={cn("bs-settings-row", className)}
      data-stack={stackControl ? "true" : undefined}
      data-settings-anchor={anchor}
      data-unimplemented-row={unimplemented ? "true" : undefined}
    >
      <div className="min-w-0 flex-1 space-y-0.5">
        <div className="flex flex-wrap items-center gap-2 text-[13px] font-medium leading-[18px] text-[var(--text-primary)]">
          <span className="inline-flex items-center gap-1.5">
            <span>{title}</span>
            {tip ? (
              <Tooltip
                content={<span className="whitespace-pre-line">{tip}</span>}
                align="start"
                delayDuration={200}
              >
                <button
                  type="button"
                  aria-label={typeof tip === "string" ? tip : undefined}
                  className="inline-flex size-4 shrink-0 items-center justify-center rounded-full text-[var(--text-tertiary)] transition-colors hover:text-[var(--text-primary)] outline-none focus-visible:shadow-[var(--shadow-focus)]"
                >
                  <CircleHelp size={13} strokeWidth={1.75} aria-hidden="true" />
                </button>
              </Tooltip>
            ) : null}
          </span>
          {unimplemented && locale ? (
            <UnimplementedBadge locale={locale} reasonKey={unimplementedReasonKey} />
          ) : null}
        </div>
        {description ? (
          <div className="max-w-[560px] whitespace-pre-line text-[12px] leading-[17px] text-[var(--text-secondary)]">
            {description}
          </div>
        ) : null}
        {reasonText ? (
          <div className="text-[11.5px] leading-4 text-[var(--status-warning-fg)]">
            {reasonText}
          </div>
        ) : null}
      </div>
      {control ? <div className="min-w-0 shrink-0">{control}</div> : null}
    </div>
  );
}
