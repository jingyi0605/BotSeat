import * as React from "react";
import * as MenuPrimitive from "@radix-ui/react-dropdown-menu";
import { Check, ChevronRight } from "lucide-react";
import { cn } from "../../lib/cn";

/**
 * Liquid glass dropdown menu (Spec 012 §3.1.5): `.bs-glass-overlay` surface,
 * 12px radius, 5px inset, 30px rows with 8px concentric radius, right-aligned
 * keycap shortcuts, danger rows and a spring pop-in from the trigger edge.
 */
export const DropdownMenu = MenuPrimitive.Root;
export const DropdownMenuTrigger = MenuPrimitive.Trigger;
export const DropdownMenuGroup = MenuPrimitive.Group;
export const DropdownMenuRadioGroup = MenuPrimitive.RadioGroup;
export const DropdownMenuSub = MenuPrimitive.Sub;

export interface DropdownMenuContentProps
  extends React.ComponentPropsWithoutRef<typeof MenuPrimitive.Content> {
  /** Render into a portal (default) to escape overflow clipping. */
  portal?: boolean;
}

export const DropdownMenuContent = React.forwardRef<HTMLDivElement, DropdownMenuContentProps>(
  function DropdownMenuContent(
    { className, sideOffset = 6, align = "start", collisionPadding = 8, portal = true, ...props },
    ref,
  ) {
    const content = (
      <MenuPrimitive.Content
        ref={ref}
        sideOffset={sideOffset}
        align={align}
        collisionPadding={collisionPadding}
        className={cn("bs-menu bs-glass-overlay", className)}
        {...props}
      />
    );
    return portal ? <MenuPrimitive.Portal>{content}</MenuPrimitive.Portal> : content;
  },
);

export interface DropdownMenuShortcutProps {
  keys: string;
  className?: string;
}

/** Right-aligned keycap shortcut hint, e.g. ⌘K or ⇧⌘P. */
export function DropdownMenuShortcut({ keys, className }: DropdownMenuShortcutProps) {
  return (
    <span className={cn("bs-menu-item-shortcut", className)} aria-hidden="true">
      <kbd className="bs-kbd" data-size="sm">
        {keys}
      </kbd>
    </span>
  );
}

export interface DropdownMenuItemProps extends React.ComponentPropsWithoutRef<typeof MenuPrimitive.Item> {
  icon?: React.ReactNode;
  shortcut?: string;
  /** Destructive action: red label & icon, red-tinted highlight. */
  danger?: boolean;
  /** Indent to align with icon-bearing siblings. */
  inset?: boolean;
}

export const DropdownMenuItem = React.forwardRef<HTMLDivElement, DropdownMenuItemProps>(
  function DropdownMenuItem({ className, icon, shortcut, danger = false, inset = false, children, ...props }, ref) {
    return (
      <MenuPrimitive.Item
        ref={ref}
        data-danger={danger ? "" : undefined}
        data-inset={inset ? "" : undefined}
        className={cn("bs-menu-item", className)}
        {...props}
      >
        {icon && (
          <span className="bs-menu-item-icon" aria-hidden="true">
            {icon}
          </span>
        )}
        <span className="min-w-0 flex-1 truncate">{children}</span>
        {shortcut && <DropdownMenuShortcut keys={shortcut} />}
      </MenuPrimitive.Item>
    );
  },
);

export interface DropdownMenuCheckboxItemProps
  extends React.ComponentPropsWithoutRef<typeof MenuPrimitive.CheckboxItem> {
  shortcut?: string;
}

export const DropdownMenuCheckboxItem = React.forwardRef<HTMLDivElement, DropdownMenuCheckboxItemProps>(
  function DropdownMenuCheckboxItem({ className, shortcut, children, ...props }, ref) {
    return (
      <MenuPrimitive.CheckboxItem
        ref={ref}
        data-inset=""
        className={cn("bs-menu-item", className)}
        {...props}
      >
        <MenuPrimitive.ItemIndicator className="bs-menu-item-check">
          <Check aria-hidden="true" />
        </MenuPrimitive.ItemIndicator>
        <span className="min-w-0 flex-1 truncate">{children}</span>
        {shortcut && <DropdownMenuShortcut keys={shortcut} />}
      </MenuPrimitive.CheckboxItem>
    );
  },
);

export const DropdownMenuRadioItem = React.forwardRef<
  HTMLDivElement,
  React.ComponentPropsWithoutRef<typeof MenuPrimitive.RadioItem>
>(function DropdownMenuRadioItem({ className, children, ...props }, ref) {
  return (
    <MenuPrimitive.RadioItem ref={ref} data-inset="" className={cn("bs-menu-item", className)} {...props}>
      <MenuPrimitive.ItemIndicator className="bs-menu-item-check">
        <Check aria-hidden="true" />
      </MenuPrimitive.ItemIndicator>
      <span className="min-w-0 flex-1 truncate">{children}</span>
    </MenuPrimitive.RadioItem>
  );
});

export const DropdownMenuLabel = React.forwardRef<
  HTMLDivElement,
  React.ComponentPropsWithoutRef<typeof MenuPrimitive.Label>
>(function DropdownMenuLabel({ className, ...props }, ref) {
  return <MenuPrimitive.Label ref={ref} className={cn("bs-menu-label", className)} {...props} />;
});

export const DropdownMenuSeparator = React.forwardRef<
  HTMLDivElement,
  React.ComponentPropsWithoutRef<typeof MenuPrimitive.Separator>
>(function DropdownMenuSeparator({ className, ...props }, ref) {
  return <MenuPrimitive.Separator ref={ref} className={cn("bs-menu-separator", className)} {...props} />;
});

export const DropdownMenuSubTrigger = React.forwardRef<
  HTMLDivElement,
  React.ComponentPropsWithoutRef<typeof MenuPrimitive.SubTrigger>
>(function DropdownMenuSubTrigger({ className, children, ...props }, ref) {
  return (
    <MenuPrimitive.SubTrigger ref={ref} className={cn("bs-menu-item", className)} {...props}>
      <span className="min-w-0 flex-1 truncate">{children}</span>
      <ChevronRight className="ml-auto size-3.5 opacity-60 shrink-0" aria-hidden="true" />
    </MenuPrimitive.SubTrigger>
  );
});

export const DropdownMenuSubContent = React.forwardRef<
  HTMLDivElement,
  React.ComponentPropsWithoutRef<typeof MenuPrimitive.SubContent>
>(function DropdownMenuSubContent({ className, sideOffset = 6, collisionPadding = 8, ...props }, ref) {
  return (
    <MenuPrimitive.Portal>
      <MenuPrimitive.SubContent
        ref={ref}
        sideOffset={sideOffset}
        collisionPadding={collisionPadding}
        className={cn("bs-menu bs-glass-overlay", className)}
        {...props}
      />
    </MenuPrimitive.Portal>
  );
});
