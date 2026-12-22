import * as React from "react";
import { createPortal } from "react-dom";
import { cn } from "../../lib/cn";

export interface ContextMenuItemSpec {
  id: string;
  label: string;
  icon?: React.ReactNode;
  disabled?: boolean;
  danger?: boolean;
  onSelect: () => void;
}

export interface ContextMenuPopoverProps {
  open: boolean;
  anchor: { x: number; y: number } | null;
  items: ContextMenuItemSpec[];
  ariaLabel?: string;
  className?: string;
  onClose: () => void;
}

const VIEWPORT_PADDING = 8;

/**
 * Cursor-anchored floating context menu sharing the `.bs-menu` liquid glass
 * surface and item tokens from `DropdownMenu`. Supports viewport clamping,
 * outside dismissal, Escape and arrow-key navigation.
 */
export function ContextMenuPopover({
  open,
  anchor,
  items,
  ariaLabel,
  className,
  onClose,
}: ContextMenuPopoverProps) {
  const menuRef = React.useRef<HTMLDivElement | null>(null);
  const [position, setPosition] = React.useState<{ left: number; top: number }>(() => ({
    left: anchor?.x ?? 0,
    top: anchor?.y ?? 0,
  }));
  const [highlightedIndex, setHighlightedIndex] = React.useState<number>(-1);
  const highlightedIndexRef = React.useRef<number>(-1);

  const updateHighlightedIndex = React.useCallback((next: number) => {
    highlightedIndexRef.current = next;
    setHighlightedIndex(next);
  }, []);

  React.useLayoutEffect(() => {
    if (!open || !anchor) return;
    const menu = menuRef.current;
    const width = menu?.offsetWidth || 184;
    const height = menu?.offsetHeight || items.length * 32 + 12;
    const maxLeft = Math.max(VIEWPORT_PADDING, window.innerWidth - width - VIEWPORT_PADDING);
    const maxTop = Math.max(VIEWPORT_PADDING, window.innerHeight - height - VIEWPORT_PADDING);
    setPosition({
      left: Math.min(Math.max(VIEWPORT_PADDING, anchor.x), maxLeft),
      top: Math.min(Math.max(VIEWPORT_PADDING, anchor.y), maxTop),
    });
  }, [open, anchor, items.length]);

  React.useEffect(() => {
    if (!open) {
      updateHighlightedIndex(-1);
      return;
    }
    updateHighlightedIndex(-1);
    menuRef.current?.focus({ preventScroll: true });

    const findNextEnabled = (start: number, step: 1 | -1) => {
      if (items.length === 0) return -1;
      for (let i = 0; i < items.length; i += 1) {
        const idx = (start + step * i + items.length) % items.length;
        if (!items[idx]?.disabled) return idx;
      }
      return -1;
    };

    const handleOutsidePress = (event: PointerEvent | MouseEvent) => {
      if (menuRef.current && event.target instanceof Node && menuRef.current.contains(event.target)) {
        return;
      }
      if (event.button === 0 || event.button === 2) {
        onClose();
      }
    };

    const handleDocumentContextMenu = (event: MouseEvent) => {
      if (event.defaultPrevented) return;
      if (menuRef.current && event.target instanceof Node && menuRef.current.contains(event.target)) {
        event.preventDefault();
        return;
      }
      onClose();
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        onClose();
        return;
      }
      if (event.key === "ArrowDown") {
        event.preventDefault();
        const prev = highlightedIndexRef.current;
        updateHighlightedIndex(findNextEnabled(prev < 0 ? 0 : prev + 1, 1));
        return;
      }
      if (event.key === "ArrowUp") {
        event.preventDefault();
        const prev = highlightedIndexRef.current;
        updateHighlightedIndex(findNextEnabled(prev < 0 ? items.length - 1 : prev - 1, -1));
        return;
      }
      if (event.key === "Home") {
        event.preventDefault();
        updateHighlightedIndex(findNextEnabled(0, 1));
        return;
      }
      if (event.key === "End") {
        event.preventDefault();
        updateHighlightedIndex(findNextEnabled(items.length - 1, -1));
        return;
      }
      if (event.key === "Enter" || event.key === " ") {
        const prev = highlightedIndexRef.current;
        const item = prev >= 0 ? items[prev] : undefined;
        if (item && !item.disabled) {
          event.preventDefault();
          onClose();
          item.onSelect();
        }
      }
    };

    const handleBlur = () => onClose();

    window.addEventListener("pointerdown", handleOutsidePress, true);
    window.addEventListener("mousedown", handleOutsidePress, true);
    window.addEventListener("contextmenu", handleDocumentContextMenu);
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("blur", handleBlur);
    return () => {
      window.removeEventListener("pointerdown", handleOutsidePress, true);
      window.removeEventListener("mousedown", handleOutsidePress, true);
      window.removeEventListener("contextmenu", handleDocumentContextMenu);
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("blur", handleBlur);
    };
  }, [open, items, onClose, updateHighlightedIndex]);

  if (!open || !anchor || typeof document === "undefined") {
    return null;
  }

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      aria-label={ariaLabel}
      tabIndex={-1}
      data-state="open"
      style={{ left: `${position.left}px`, top: `${position.top}px` }}
      className={cn("bs-menu bs-context-menu bs-glass-overlay", className)}
      onContextMenu={(event) => event.preventDefault()}
    >
      {items.map((item, idx) => (
        <div
          key={item.id}
          role="menuitem"
          aria-disabled={item.disabled || undefined}
          data-disabled={item.disabled ? "" : undefined}
          data-danger={item.danger ? "" : undefined}
          data-highlighted={highlightedIndex === idx && !item.disabled ? "" : undefined}
          className="bs-menu-item cursor-pointer"
          onPointerMove={() => {
            if (!item.disabled) updateHighlightedIndex(idx);
          }}
          onPointerLeave={() => {
            if (highlightedIndexRef.current === idx) {
              updateHighlightedIndex(-1);
            }
          }}
          onClick={() => {
            if (item.disabled) return;
            onClose();
            item.onSelect();
          }}
        >
          {item.icon && (
            <span className="bs-menu-item-icon" aria-hidden="true">
              {item.icon}
            </span>
          )}
          <span className="min-w-0 flex-1 truncate">{item.label}</span>
        </div>
      ))}
    </div>,
    document.body,
  );
}
