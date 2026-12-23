import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { cn } from "../../../lib/cn";

export interface LibraryPopoverProps {
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  align?: "start" | "end";
  trigger: (props: {
    open: boolean;
    toggle: () => void;
    ref: React.RefObject<HTMLSpanElement | null>;
  }) => ReactNode;
  children: ReactNode;
  className?: string;
}

/**
 * Lightweight portal popover matching Radix Popover positioning & dismiss behavior
 * (outside click + Escape + viewport collision clamping) with zero extra dependencies.
 */
export function LibraryPopover({
  open: controlledOpen,
  onOpenChange,
  align = "start",
  trigger,
  children,
  className,
}: LibraryPopoverProps) {
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false);
  const open = controlledOpen !== undefined ? controlledOpen : uncontrolledOpen;
  const setOpen = (next: boolean) => {
    if (controlledOpen === undefined) setUncontrolledOpen(next);
    onOpenChange?.(next);
  };

  const triggerWrapRef = useRef<HTMLSpanElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);
  const [pos, setPos] = useState<{ top: number; left: number } | null>(null);
  const onOpenChangeRef = useRef(onOpenChange);
  onOpenChangeRef.current = onOpenChange;
  const controlledRef = useRef(controlledOpen !== undefined);
  controlledRef.current = controlledOpen !== undefined;

  useLayoutEffect(() => {
    if (!open) {
      setPos(null);
      return;
    }
    const updatePosition = () => {
      const anchor = triggerWrapRef.current;
      if (!anchor) return;
      const rect = anchor.getBoundingClientRect();
      const panelWidth = panelRef.current?.offsetWidth ?? 240;
      const panelHeight = panelRef.current?.offsetHeight ?? 200;
      const vw = window.innerWidth || 1280;
      const vh = window.innerHeight || 800;
      const pad = 12;

      let left = align === "end" ? rect.right - panelWidth : rect.left;
      left = Math.max(pad, Math.min(left, vw - panelWidth - pad));

      let top = rect.bottom + 6;
      if (top + panelHeight + pad > vh && rect.top - panelHeight - 6 >= pad) {
        top = rect.top - panelHeight - 6;
      }
      setPos({ top, left });
    };
    updatePosition();
    const raf = window.requestAnimationFrame(updatePosition);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open, align]);

  useEffect(() => {
    if (!open) return;
    const close = () => {
      if (!controlledRef.current) setUncontrolledOpen(false);
      onOpenChangeRef.current?.(false);
    };
    const onPointerDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (triggerWrapRef.current?.contains(target)) return;
      if (panelRef.current?.contains(target)) return;
      close();
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") close();
    };
    document.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const portalTarget = typeof document !== "undefined" ? document.body : null;

  return (
    <>
      <span ref={triggerWrapRef} className="inline-flex shrink-0">
        {trigger({ open, toggle: () => setOpen(!open), ref: triggerWrapRef })}
      </span>
      {open &&
        portalTarget &&
        createPortal(
          <div
            ref={panelRef}
            className={cn("library-popover-panel", className)}
            style={{
              position: "fixed",
              top: pos ? `${pos.top}px` : "-9999px",
              left: pos ? `${pos.left}px` : "-9999px",
            }}
          >
            {children}
          </div>,
          portalTarget,
        )}
    </>
  );
}
