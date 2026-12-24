import * as React from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import { cn } from "../../lib/cn";
import { IconButton } from "./Button";

export interface ModalProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: React.ReactNode;
  description?: React.ReactNode;
  children?: React.ReactNode;
  footer?: React.ReactNode;
  /** Optional leading icon tile shown beside the title. */
  icon?: React.ReactNode;
  /** Optional header action controls rendered immediately to the left of the close button. */
  headerActions?: React.ReactNode;
  /** 400 / 480 (default) / 640 px maximum width. */
  size?: "sm" | "md" | "lg";
  /** Escape hatch for bespoke widths (overrides `size`). */
  maxWidthClass?: string;
  closeLabel?: string;
  hideClose?: boolean;
  /** Element to focus on open (defaults to the first focusable element). */
  initialFocusRef?: React.RefObject<HTMLElement | null>;
  /** Expand to full viewport height/width on mobile (< 768px), e.g. rich preview modals. */
  fullScreenOnMobile?: boolean;
  className?: string;
}

const SIZE_CLASSES = {
  sm: "max-w-[400px]",
  md: "max-w-[480px]",
  lg: "max-w-[640px]",
} as const;

/**
 * Liquid glass modal dialog. Radix provides the focus trap, Esc to close,
 * scroll lock and focus restoration; the spring scale+fade entrance and the
 * faster exit live in `.bs-dialog` (components.css).
 */
export function Modal({
  open,
  onOpenChange,
  title,
  description,
  children,
  footer,
  icon,
  headerActions,
  size = "md",
  maxWidthClass,
  closeLabel = "Close",
  hideClose = false,
  initialFocusRef,
  fullScreenOnMobile = false,
  className,
}: ModalProps) {
  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="bs-dialog-overlay" />
        <DialogPrimitive.Content
          className={cn(
            "bs-dialog bs-glass-overlay",
            fullScreenOnMobile && "bs-mobile-fullscreen-modal",
            maxWidthClass ?? SIZE_CLASSES[size],
            className,
          )}
          {...(description ? {} : { "aria-describedby": undefined })}
          onOpenAutoFocus={(event) => {
            if (initialFocusRef?.current) {
              event.preventDefault();
              initialFocusRef.current.focus();
            }
          }}
        >
          <div className="flex items-start gap-3 px-5 pt-5">
            {icon && (
              <span className="bs-card-icon mt-px" aria-hidden="true">
                {icon}
              </span>
            )}
            <div className="min-w-0 flex-1 pt-px">
              <DialogPrimitive.Title className="font-[var(--bs-font-display)] text-[16px] leading-[22px] font-semibold tracking-[-0.012em] text-[var(--text-primary)]">
                {title}
              </DialogPrimitive.Title>
              {description && (
                <DialogPrimitive.Description className="mt-1 text-body-sm text-[var(--text-secondary)]">
                  {description}
                </DialogPrimitive.Description>
              )}
            </div>
            {(headerActions || !hideClose) && (
              <div className="-mr-1.5 -mt-1 flex shrink-0 items-center gap-1">
                {headerActions}
                {!hideClose && (
                  <DialogPrimitive.Close asChild>
                    <IconButton label={closeLabel} size="sm" pill>
                      <X strokeWidth={1.75} />
                    </IconButton>
                  </DialogPrimitive.Close>
                )}
              </div>
            )}
          </div>
          <div className={cn("min-h-0 flex-1 overflow-y-auto px-5 pt-4", footer ? "pb-5" : "pb-6")}>
            {children}
          </div>
          {footer && <div className="bs-dialog-footer">{footer}</div>}
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
