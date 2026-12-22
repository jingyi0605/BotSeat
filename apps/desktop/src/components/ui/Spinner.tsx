import { cn } from "../../lib/cn";

export interface SpinnerProps {
  /** Diameter in px. */
  size?: number;
  /** Accessible label; when omitted the spinner is decorative. */
  label?: string;
  className?: string;
}

/**
 * Hairline activity ring: a faint full track plus a 1/4 arc that rotates.
 * Inherits `currentColor`, so it always matches the surrounding text tone.
 */
export function Spinner({ size = 14, label, className }: SpinnerProps) {
  const stroke = size <= 14 ? 1.75 : 2;
  const r = (size - stroke) / 2;
  const c = 2 * Math.PI * r;
  return (
    <svg
      className={cn("bs-spinner", className)}
      width={size}
      height={size}
      viewBox={`0 0 ${size} ${size}`}
      role={label ? "status" : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
    >
      <circle className="bs-spinner-track" cx={size / 2} cy={size / 2} r={r} strokeWidth={stroke} />
      <circle
        className="bs-spinner-arc"
        cx={size / 2}
        cy={size / 2}
        r={r}
        strokeWidth={stroke}
        strokeDasharray={`${c * 0.28} ${c}`}
      />
    </svg>
  );
}
