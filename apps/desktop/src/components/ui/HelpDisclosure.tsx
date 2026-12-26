import * as React from "react";
import { ChevronDown, CircleHelp } from "lucide-react";
import { cn } from "../../lib/cn";

export interface HelpButtonProps {
  /** Accessible name; also the visible text for the pill variant. */
  label: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Id of the `HelpPanel` this button toggles. */
  controls: string;
  /** `icon`: compact circular "?" next to a field; `pill`: labelled trigger. */
  variant?: "icon" | "pill";
  /** Leading glyph for the pill variant (defaults to a help glyph). */
  icon?: React.ReactNode;
  className?: string;
}

/** Toggle for a `HelpPanel`; never activates an enclosing label or switch. */
export function HelpButton({
  label,
  open,
  onOpenChange,
  controls,
  variant = "icon",
  icon,
  className,
}: HelpButtonProps) {
  const pill = variant === "pill";
  return (
    <button
      type="button"
      className={cn(pill ? "bs-help-trigger" : "bs-help-icon", className)}
      aria-label={pill ? undefined : label}
      title={pill ? undefined : label}
      aria-expanded={open}
      aria-controls={controls}
      onClick={(e) => {
        e.preventDefault();
        e.stopPropagation();
        onOpenChange(!open);
      }}
    >
      {pill ? (
        <>
          {icon ?? <CircleHelp strokeWidth={1.75} aria-hidden="true" />}
          <span>{label}</span>
          <ChevronDown className="bs-help-chevron" strokeWidth={1.9} aria-hidden="true" />
        </>
      ) : (
        <CircleHelp strokeWidth={1.75} aria-hidden="true" />
      )}
    </button>
  );
}

export interface HelpPanelProps {
  id: string;
  /** Region name announced to assistive tech. */
  label: string;
  /** Rendered as a bullet list; pass `children` for free-form content instead. */
  items?: readonly React.ReactNode[];
  children?: React.ReactNode;
  className?: string;
}

/** Quiet inset note revealed by a help toggle. Mount only while open. */
export function HelpPanel({ id, label, items, children, className }: HelpPanelProps) {
  return (
    <div id={id} role="region" aria-label={label} className={cn("bs-help-panel", className)}>
      {items && items.length > 0 ? (
        <ul className="bs-help-list">
          {items.map((item, idx) => (
            <li key={idx}>{item}</li>
          ))}
        </ul>
      ) : (
        children
      )}
    </div>
  );
}

export interface HelpDisclosureProps {
  /** Trigger text; also names the revealed region. */
  label: string;
  items?: readonly React.ReactNode[];
  children?: React.ReactNode;
  defaultOpen?: boolean;
  /** Optional leading icon for the trigger (defaults to a help glyph). */
  icon?: React.ReactNode;
  className?: string;
  panelClassName?: string;
}

/**
 * Collapsed-by-default help pill. Keeps must-read notes one click away without
 * occupying layout space until requested.
 */
export function HelpDisclosure({
  label,
  items,
  children,
  defaultOpen = false,
  icon,
  className,
  panelClassName,
}: HelpDisclosureProps) {
  const [open, setOpen] = React.useState(defaultOpen);
  const panelId = React.useId();
  return (
    <div className={cn("bs-help", className)} data-open={open ? "true" : undefined}>
      <HelpButton
        variant="pill"
        label={label}
        icon={icon}
        open={open}
        onOpenChange={setOpen}
        controls={panelId}
      />
      {open && (
        <HelpPanel id={panelId} label={label} items={items} className={panelClassName}>
          {children}
        </HelpPanel>
      )}
    </div>
  );
}
