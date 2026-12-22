import * as React from "react";
import * as TooltipPrimitive from "@radix-ui/react-tooltip";
import { cn } from "../../lib/cn";

export interface TooltipProviderProps {
  children: React.ReactNode;
  /** Hover intent delay before the first tooltip opens. */
  delayDuration?: number;
  /** Window in which moving to a sibling trigger opens instantly. */
  skipDelayDuration?: number;
}

/**
 * Mount once near the app root. Groups tooltips so that sweeping across a
 * toolbar opens neighbours instantly after the first one (macOS behaviour).
 */
export function TooltipProvider({
  children,
  delayDuration = 450,
  skipDelayDuration = 280,
}: TooltipProviderProps) {
  return (
    <TooltipPrimitive.Provider delayDuration={delayDuration} skipDelayDuration={skipDelayDuration}>
      {children}
    </TooltipPrimitive.Provider>
  );
}

export interface TooltipProps {
  /** Tooltip body. */
  content: React.ReactNode;
  /** Keyboard shortcut rendered as compact keycaps, e.g. "⌘K" or ["⇧", "⌘", "P"]. */
  shortcut?: string | readonly string[];
  /** A single focusable element (rendered via Radix `asChild`). */
  children: React.ReactElement;
  side?: "top" | "right" | "bottom" | "left";
  align?: "start" | "center" | "end";
  sideOffset?: number;
  delayDuration?: number;
  disabled?: boolean;
  className?: string;
}

/** Splits "⇧⌘P" into ["⇧", "⌘", "P"]; keeps multi-letter tokens like "Esc". */
export function splitShortcut(shortcut: string | readonly string[]): string[] {
  if (typeof shortcut !== "string") return [...shortcut];
  if (/\s|\+/.test(shortcut)) return shortcut.split(/\s+|\+/).filter(Boolean);
  const modifiers = /[⌘⇧⌥⌃]/u;
  const keys: string[] = [];
  let rest = "";
  for (const ch of Array.from(shortcut)) {
    if (modifiers.test(ch)) keys.push(ch);
    else rest += ch;
  }
  if (rest) keys.push(rest);
  return keys;
}

/** Obsidian glass tooltip with optional shortcut keycaps. */
export function Tooltip({
  content,
  shortcut,
  children,
  side = "top",
  align = "center",
  sideOffset = 7,
  delayDuration,
  disabled = false,
  className,
}: TooltipProps) {
  if (disabled) return children;
  return (
    <TooltipPrimitive.Root delayDuration={delayDuration}>
      <TooltipPrimitive.Trigger asChild>{children}</TooltipPrimitive.Trigger>
      <TooltipPrimitive.Portal>
        <TooltipPrimitive.Content
          side={side}
          align={align}
          sideOffset={sideOffset}
          collisionPadding={8}
          className={cn("bs-tooltip", className)}
        >
          <span className="min-w-0">{content}</span>
          {shortcut && (
            <span className="bs-tooltip-shortcut" aria-hidden="true">
              {splitShortcut(shortcut).map((key, index) => (
                <kbd key={`${key}-${index}`}>{key}</kbd>
              ))}
            </span>
          )}
        </TooltipPrimitive.Content>
      </TooltipPrimitive.Portal>
    </TooltipPrimitive.Root>
  );
}
