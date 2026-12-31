import { useEffect, useState } from "react";
import { cn } from "../../lib/cn";
import appIcon from "../../assets/botseat-app-icon.png";

export interface BrandMarkProps {
  size?: number;
  src?: string | null;
  className?: string;
}

/** BotSeat app icon (or enterprise custom brand icon with automatic fallback). */
export function BrandMark({ size = 32, src, className }: BrandMarkProps) {
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setFailed(false);
  }, [src]);

  const effectiveSrc = src && !failed ? src : appIcon;

  return (
    <img
      src={effectiveSrc}
      alt=""
      aria-hidden="true"
      draggable={false}
      onError={() => {
        if (src) setFailed(true);
      }}
      className={cn("bs-brand-mark", className)}
      style={{
        width: size,
        height: size,
        borderRadius: Math.round(size * 0.24),
        objectFit: "cover",
      }}
    />
  );
}
