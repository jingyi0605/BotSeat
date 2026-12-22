import * as React from "react";
import { cn } from "../../lib/cn";
import { Spinner } from "./Spinner";

export type ButtonVariant =
  | "primary"
  | "secondary"
  | "glass"
  | "ghost"
  | "danger"
  | "danger-solid";
export type ButtonSize = "xs" | "sm" | "md" | "lg";

export interface ButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  pill?: boolean;
  /** Shows a centered spinner, keeps the button width stable and blocks clicks. */
  loading?: boolean;
  /** Accessible text announced while loading (defaults to the visible label). */
  loadingLabel?: string;
  leftIcon?: React.ReactNode;
  rightIcon?: React.ReactNode;
  fullWidth?: boolean;
}

const SPINNER_SIZE: Record<ButtonSize, number> = { xs: 12, sm: 13, md: 14, lg: 16 };

/**
 * Pressable text button. Optical materials (sheen, Fresnel lip, press scale,
 * focus halo) live in `styles/components.css` under `.bs-btn`.
 */
export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  {
    className,
    variant = "secondary",
    size = "md",
    pill = false,
    loading = false,
    loadingLabel,
    leftIcon,
    rightIcon,
    fullWidth = false,
    disabled,
    type = "button",
    children,
    ...props
  },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      data-variant={variant}
      data-size={size}
      data-pill={pill || undefined}
      data-loading={loading || undefined}
      data-left-icon={leftIcon ? "" : undefined}
      data-right-icon={rightIcon ? "" : undefined}
      className={cn("bs-btn", fullWidth && "w-full", className)}
      {...props}
    >
      <span className="bs-btn-content">
        {leftIcon}
        {children}
        {rightIcon}
      </span>
      {loading && (
        <span className="bs-btn-spinner">
          <Spinner size={SPINNER_SIZE[size]} label={loadingLabel} />
        </span>
      )}
    </button>
  );
});

export type IconButtonVariant = "ghost" | "secondary" | "primary" | "glass" | "danger";

export interface IconButtonProps extends React.ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: IconButtonVariant;
  size?: "sm" | "md" | "lg";
  pill?: boolean;
  loading?: boolean;
  /** Accessible name; also used as native title unless `nativeTitle` is false. */
  label: string;
  /** Set to false when wrapping with `<Tooltip>` to avoid a double tooltip. */
  nativeTitle?: boolean;
}

const ICON_SPINNER_SIZE = { sm: 13, md: 14, lg: 16 } as const;

export const IconButton = React.forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  {
    className,
    variant = "ghost",
    size = "md",
    pill = false,
    loading = false,
    label,
    nativeTitle = true,
    disabled,
    type = "button",
    children,
    ...props
  },
  ref,
) {
  return (
    <button
      ref={ref}
      type={type}
      aria-label={label}
      title={nativeTitle ? label : undefined}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      data-variant={variant}
      data-size={size}
      data-icon-only=""
      data-pill={pill || undefined}
      data-loading={loading || undefined}
      className={cn("bs-btn bs-touch-target", className)}
      {...props}
    >
      <span className="bs-btn-content">{children}</span>
      {loading && (
        <span className="bs-btn-spinner">
          <Spinner size={ICON_SPINNER_SIZE[size]} />
        </span>
      )}
    </button>
  );
});
