import { cn } from "../../lib/cn";
import appIcon from "../../assets/botseat-app-icon.png";

export interface BrandMarkProps {
  size?: number;
  className?: string;
}

/** BotSeat app icon (rounded-square artwork shared with the landing site). */
export function BrandMark({ size = 32, className }: BrandMarkProps) {
  return (
    <img
      src={appIcon}
      alt=""
      aria-hidden="true"
      draggable={false}
      className={cn("bs-brand-mark", className)}
      style={{ width: size, height: size, borderRadius: Math.round(size * 0.24) }}
    />
  );
}
