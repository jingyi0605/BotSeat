import * as React from "react";
import { X } from "lucide-react";
import { cn } from "../../lib/cn";

export type CardStripe = "none" | "warning" | "danger" | "info" | "success" | "enterprise" | "accent";

export interface CardProps extends React.HTMLAttributes<HTMLDivElement> {
  /** 3px leading tone stripe, clipped by the card's concentric radius. */
  accentStripe?: CardStripe;
  padded?: boolean;
  /** Hover lift + press settle; adds button semantics when `onClick` is set. */
  interactive?: boolean;
  /** Accent outline for selectable cards (radio-card patterns). */
  selected?: boolean;
}

export const Card = React.forwardRef<HTMLDivElement, CardProps>(function Card(
  {
    className,
    accentStripe = "none",
    padded = true,
    interactive = false,
    selected = false,
    onClick,
    onKeyDown,
    ...props
  },
  ref,
) {
  const pressable = interactive && Boolean(onClick);
  return (
    <div
      ref={ref}
      data-stripe={accentStripe === "none" ? undefined : accentStripe}
      data-interactive={interactive ? "" : undefined}
      data-selected={selected ? "" : undefined}
      role={pressable && !props.role ? "button" : props.role}
      tabIndex={pressable ? (props.tabIndex ?? 0) : props.tabIndex}
      onClick={onClick}
      onKeyDown={(event) => {
        onKeyDown?.(event);
        if (pressable && !event.defaultPrevented && (event.key === "Enter" || event.key === " ")) {
          event.preventDefault();
          event.currentTarget.click();
        }
      }}
      className={cn("bs-card", padded && "p-4", accentStripe !== "none" && padded && "pl-[19px]", className)}
      {...props}
    />
  );
});

export interface CardHeaderProps extends Omit<React.HTMLAttributes<HTMLDivElement>, "title"> {
  title: React.ReactNode;
  description?: React.ReactNode;
  icon?: React.ReactNode;
  iconTone?: "neutral" | "warning" | "danger" | "success" | "info" | "accent";
  actions?: React.ReactNode;
}

/** Card heading rhythm: 30px icon tile · 15/22 title · 12/17 description · trailing actions. */
export function CardHeader({
  title,
  description,
  icon,
  iconTone = "neutral",
  actions,
  className,
  ...props
}: CardHeaderProps) {
  return (
    <div className={cn("flex items-start gap-3", className)} {...props}>
      {icon && (
        <span className="bs-card-icon" data-tone={iconTone} aria-hidden="true">
          {icon}
        </span>
      )}
      <div className="min-w-0 flex-1">
        <div className="text-h2 text-[var(--text-primary)]">{title}</div>
        {description && (
          <div className="mt-0.5 text-caption text-[var(--text-secondary)]">{description}</div>
        )}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-2">{actions}</div>}
    </div>
  );
}

export function CardFooter({ className, ...props }: React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={cn(
        "mt-4 flex flex-wrap items-center justify-end gap-2 border-t border-[var(--border-hairline)] pt-3.5",
        className,
      )}
      {...props}
    />
  );
}

export interface BannerProps extends React.HTMLAttributes<HTMLDivElement> {
  tone: "danger" | "warning" | "info" | "success" | "enterprise";
  variant?: "default" | "capsule";
  icon?: React.ReactNode;
  heading?: React.ReactNode;
  action?: React.ReactNode;
  onDismiss?: () => void;
  dismissLabel?: string;
}

/**
 * Status banner. A tone-tinted gradient over an opaque base keeps it legible
 * on glass, while body copy stays in --text-primary for calm. The `capsule`
 * variant matches the 36px Liquid Glass floating controls in the chat header.
 */
export function Banner({
  tone,
  variant = "default",
  icon,
  heading,
  action,
  onDismiss,
  dismissLabel = "Dismiss",
  className,
  children,
  ...props
}: BannerProps) {
  return (
    <div
      role={tone === "danger" ? "alert" : "status"}
      data-tone={tone}
      data-variant={variant}
      className={cn("bs-banner", className)}
      {...props}
    >
      {icon && (
        <span className="bs-banner-icon" aria-hidden="true">
          {icon}
        </span>
      )}
      <div className="bs-banner-body min-w-0 flex-1">
        {heading && <div className="bs-banner-heading">{heading}</div>}
        {children && (
          <div className={cn("bs-banner-desc", heading ? "text-[var(--text-secondary)]" : "text-[var(--text-primary)]")}>
            {children}
          </div>
        )}
      </div>
      {(action || onDismiss) && (
        <div className="flex shrink-0 items-center gap-1.5">
          {action}
          {onDismiss && (
            <button
              type="button"
              aria-label={dismissLabel}
              onClick={onDismiss}
              className="bs-btn"
              data-variant="ghost"
              data-size="sm"
              data-icon-only=""
            >
              <X strokeWidth={1.75} aria-hidden="true" />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
