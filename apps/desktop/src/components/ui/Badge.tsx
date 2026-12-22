import * as React from "react";
import { cn } from "../../lib/cn";

export type BadgeTone = "neutral" | "success" | "warning" | "danger" | "info" | "enterprise" | "accent";

export interface BadgeProps extends React.HTMLAttributes<HTMLSpanElement> {
  tone?: BadgeTone;
  /** Leading 6px status dot. */
  dot?: boolean;
  /** Calm radiating halo around the dot (implies `dot`). */
  pulse?: boolean;
  size?: "sm" | "md";
  icon?: React.ReactNode;
}

/** Semantic status pill: tinted surface, 1px tone rim, high-contrast label. */
export function Badge({
  className,
  tone = "neutral",
  dot = false,
  pulse = false,
  size = "md",
  icon,
  children,
  ...props
}: BadgeProps) {
  const showDot = dot || pulse;
  return (
    <span
      data-tone={tone}
      data-size={size}
      data-has-dot={showDot ? "" : undefined}
      className={cn("bs-badge", className)}
      {...props}
    >
      {showDot && <span aria-hidden="true" className={cn("bs-dot", pulse && "bs-status-pulse")} />}
      {icon}
      {children}
    </span>
  );
}

export interface StatusDotProps {
  tone?: Exclude<BadgeTone, "neutral" | "accent"> | "neutral";
  pulse?: boolean;
  className?: string;
}

/** Standalone status dot for avatars, list rows and connection indicators. */
export function StatusDot({ tone = "success", pulse = false, className }: StatusDotProps) {
  return (
    <span
      aria-hidden="true"
      className={cn("bs-dot", pulse && "bs-status-pulse", className)}
      style={{ color: tone === "neutral" ? "var(--text-tertiary)" : `var(--status-${tone}-dot)` }}
    />
  );
}

export interface CountBadgeProps {
  count: number;
  tone?: "danger" | "warning" | "info" | "neutral";
  /** Values above `max` render as `max+`. */
  max?: number;
  size?: "sm" | "md";
  /** Draws a 2px canvas-coloured ring so the badge can sit on avatars. */
  ring?: boolean;
  /** Accessible label, e.g. "3 unread". */
  label?: string;
  className?: string;
}

export function CountBadge({
  count,
  tone = "danger",
  max = 99,
  size = "md",
  ring = false,
  label,
  className,
}: CountBadgeProps) {
  return (
    <span
      data-tone={tone}
      data-size={size}
      data-ring={ring ? "" : undefined}
      aria-label={label}
      className={cn("bs-count", className)}
    >
      {count > max ? `${max}+` : count}
    </span>
  );
}
