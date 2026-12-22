import * as SwitchPrimitive from "@radix-ui/react-switch";
import { cn } from "../../lib/cn";

export interface SwitchProps {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  ariaLabel: string;
  disabled?: boolean;
  size?: "sm" | "md";
  id?: string;
  className?: string;
}

/**
 * macOS-style switch: white liquid thumb with a specular cap, springy travel,
 * and a horizontal stretch while pressed (see `.bs-switch` in components.css).
 */
export function Switch({
  checked,
  onCheckedChange,
  ariaLabel,
  disabled = false,
  size = "md",
  id,
  className,
}: SwitchProps) {
  return (
    <SwitchPrimitive.Root
      id={id}
      checked={checked}
      onCheckedChange={onCheckedChange}
      aria-label={ariaLabel}
      disabled={disabled}
      data-size={size}
      className={cn("bs-switch", className)}
    >
      <SwitchPrimitive.Thumb className="bs-switch-thumb" />
    </SwitchPrimitive.Root>
  );
}
