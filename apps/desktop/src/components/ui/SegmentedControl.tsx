import * as React from "react";
import { cn } from "../../lib/cn";

export interface SegmentedOption<T extends string> {
  value: T;
  label: React.ReactNode;
  icon?: React.ReactNode;
  disabled?: boolean;
}

export interface SegmentedControlProps<T extends string> {
  /** Active option value, or `null` when representing a mixed/unset batch state. */
  value: T | null;
  onChange: (value: T) => void;
  options: readonly SegmentedOption<T>[];
  size?: "xs" | "sm" | "md";
  pill?: boolean;
  fullWidth?: boolean;
  ariaLabel: string;
  className?: string;
}

interface ThumbRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

const useIsomorphicLayoutEffect = typeof window !== "undefined" ? React.useLayoutEffect : React.useEffect;

/**
 * Liquid segmented control with a spring-driven sliding indicator.
 * The thumb is measured from the active item's offset box and re-measured
 * whenever the control resizes (locale switch, font load, container width).
 * Implements the WAI-ARIA radio group pattern with roving tabindex.
 */
export function SegmentedControl<T extends string>({
  value,
  onChange,
  options,
  size = "sm",
  pill = false,
  fullWidth = false,
  ariaLabel,
  className,
}: SegmentedControlProps<T>) {
  const rootRef = React.useRef<HTMLDivElement>(null);
  const itemRefs = React.useRef(new Map<T, HTMLButtonElement>());
  const [thumb, setThumb] = React.useState<ThumbRect | null>(null);
  // The very first placement must not animate in from the origin.
  const [animate, setAnimate] = React.useState(false);

  const measure = React.useCallback(() => {
    const el = value === null ? undefined : itemRefs.current.get(value);
    if (!el || el.offsetWidth === 0) {
      setThumb(null);
      setAnimate(false);
      return;
    }
    setThumb((prev) => {
      const next = { x: el.offsetLeft, y: el.offsetTop, width: el.offsetWidth, height: el.offsetHeight };
      if (
        prev &&
        prev.x === next.x &&
        prev.y === next.y &&
        prev.width === next.width &&
        prev.height === next.height
      ) {
        return prev;
      }
      return next;
    });
  }, [value]);

  // Labels may change without a value change (e.g. locale switch): re-measure
  // after every commit; `measure` bails out when the box is unchanged.
  useIsomorphicLayoutEffect(() => {
    measure();
  });

  const optionsKey = options.map((o) => o.value).join("\u0000");

  React.useEffect(() => {
    if (!thumb || animate) return;
    const frame = requestAnimationFrame(() => setAnimate(true));
    return () => cancelAnimationFrame(frame);
  }, [thumb, animate]);

  React.useEffect(() => {
    const root = rootRef.current;
    if (!root || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => measure());
    observer.observe(root);
    itemRefs.current.forEach((el) => observer.observe(el));
    return () => observer.disconnect();
  }, [measure, optionsKey]);

  const enabled = options.filter((o) => !o.disabled);

  const focusAndSelect = (next: SegmentedOption<T> | undefined) => {
    if (!next) return;
    itemRefs.current.get(next.value)?.focus();
    if (next.value !== value) onChange(next.value);
  };

  const onKeyDown = (event: React.KeyboardEvent<HTMLButtonElement>) => {
    if (enabled.length === 0) return;
    const index = enabled.findIndex((o) => o.value === value);
    const rtl = rootRef.current ? getComputedStyle(rootRef.current).direction === "rtl" : false;
    const forward = rtl ? "ArrowLeft" : "ArrowRight";
    const backward = rtl ? "ArrowRight" : "ArrowLeft";
    if (event.key === forward || event.key === "ArrowDown") {
      event.preventDefault();
      focusAndSelect(enabled[index < 0 ? 0 : (index + 1) % enabled.length]);
    } else if (event.key === backward || event.key === "ArrowUp") {
      event.preventDefault();
      focusAndSelect(enabled[index < 0 ? enabled.length - 1 : (index - 1 + enabled.length) % enabled.length]);
    } else if (event.key === "Home") {
      event.preventDefault();
      focusAndSelect(enabled[0]);
    } else if (event.key === "End") {
      event.preventDefault();
      focusAndSelect(enabled[enabled.length - 1]);
    }
  };

  const focusableValue =
    value !== null && enabled.some((o) => o.value === value) ? value : (enabled[0]?.value ?? null);

  return (
    <div
      ref={rootRef}
      role="radiogroup"
      aria-label={ariaLabel}
      data-size={size}
      data-pill={pill || undefined}
      data-full-width={fullWidth || undefined}
      data-measured={thumb ? "" : undefined}
      className={cn("bs-segmented", className)}
    >
      <span
        aria-hidden="true"
        className="bs-segmented-thumb"
        data-instant={animate ? undefined : ""}
        style={
          thumb
            ? {
                width: thumb.width,
                height: thumb.height,
                transform: `translate3d(${thumb.x}px, ${thumb.y}px, 0)`,
              }
            : { opacity: 0 }
        }
      />
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            ref={(el) => {
              if (el) itemRefs.current.set(opt.value, el);
              else itemRefs.current.delete(opt.value);
            }}
            type="button"
            role="radio"
            aria-checked={active}
            tabIndex={opt.value === focusableValue ? 0 : -1}
            disabled={opt.disabled}
            data-size={size}
            onClick={() => onChange(opt.value)}
            onKeyDown={onKeyDown}
            className="bs-segmented-item"
          >
            {opt.icon}
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}
