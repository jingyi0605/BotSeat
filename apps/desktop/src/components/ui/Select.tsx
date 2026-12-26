import * as React from "react";
import * as PopoverPrimitive from "@radix-ui/react-popover";
import { Check, ChevronDown, Search } from "lucide-react";
import { cn } from "../../lib/cn";

export interface SelectOption {
  value: string;
  label: string;
  /** Decorative icon shown in the menu and on the selected value. */
  icon?: React.ReactNode;
  /** Optional group heading rendered with `.bs-menu-label`. */
  group?: string;
  /** Optional muted secondary text (e.g. raw model ID when different from label). */
  description?: string;
  /** Extra search keywords matched alongside label, value, group, and description. */
  keywords?: string;
  disabled?: boolean;
}

export interface SelectProps {
  id?: string;
  value: string;
  onValueChange: (value: string) => void;
  options: readonly SelectOption[];
  placeholder?: string;
  disabled?: boolean;
  "aria-label"?: string;
  "aria-labelledby"?: string;
  "data-testid"?: string;
  /** Trigger visual preset: `default` uses `.bs-settings-select`, `inspector` uses `.bs-inspector-select`. */
  variant?: "default" | "inspector";
  className?: string;
  contentClassName?: string;
  /** Keep secondary text on the same line as the option label. */
  inlineDescription?: boolean;
  /** Show a search input inside the liquid glass menu. */
  searchable?: boolean;
  searchPlaceholder?: string;
  emptyText?: string;
  align?: "start" | "center" | "end";
  /** Render the popup inside a Portal (default true) so it escapes overflow clipping. */
  portal?: boolean;
}

function OptionIcon({ icon }: { icon: React.ReactNode }) {
  return icon ? (
    <span aria-hidden="true" className="flex size-4 shrink-0 [&>*]:size-full">
      {icon}
    </span>
  ) : null;
}

/**
 * Liquid glass Select built directly on Radix Popover and the global
 * `.bs-menu.bs-glass-overlay` / `.bs-menu-label` / `.bs-menu-item` classes.
 */
export const Select = React.forwardRef<HTMLButtonElement, SelectProps>(function Select(
  {
    id,
    value,
    onValueChange,
    options,
    placeholder = "",
    disabled = false,
    "aria-label": ariaLabel,
    "aria-labelledby": ariaLabelledBy,
    "data-testid": dataTestId,
    variant = "default",
    className,
    contentClassName,
    inlineDescription = false,
    searchable = false,
    searchPlaceholder = "Search...",
    emptyText = "No matches",
    align = "start",
    portal = true,
  },
  ref,
) {
  const [open, setOpen] = React.useState(false);
  const [query, setQuery] = React.useState("");
  const [activeIndex, setActiveIndex] = React.useState(-1);
  const searchRef = React.useRef<HTMLInputElement>(null);
  const listRef = React.useRef<HTMLDivElement>(null);
  const listboxId = React.useId();

  const selected = React.useMemo(
    () => options.find((opt) => opt.value === value) ?? null,
    [options, value],
  );

  const filtered = React.useMemo(() => {
    if (!searchable) return options;
    const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (terms.length === 0) return options;
    return options.filter((opt) => {
      const haystack = [opt.label, opt.value, opt.group, opt.description, opt.keywords]
        .filter(Boolean)
        .join(" ")
        .toLowerCase();
      return terms.every((term) => haystack.includes(term));
    });
  }, [options, query, searchable]);

  const grouped = React.useMemo(() => {
    const groups: Array<{ name: string; items: Array<{ option: SelectOption; flatIndex: number }> }> = [];
    const byName = new Map<string, number>();
    filtered.forEach((option, flatIndex) => {
      const name = option.group ?? "";
      const existingIdx = byName.get(name);
      if (existingIdx !== undefined) {
        groups[existingIdx]!.items.push({ option, flatIndex });
      } else {
        byName.set(name, groups.length);
        groups.push({ name, items: [{ option, flatIndex }] });
      }
    });
    return groups;
  }, [filtered]);

  const handleOpenChange = (next: boolean) => {
    if (disabled && next) return;
    setOpen(next);
    if (next) {
      setQuery("");
      const idx = options.findIndex((opt) => opt.value === value && !opt.disabled);
      setActiveIndex(idx >= 0 ? idx : options.findIndex((opt) => !opt.disabled));
    } else {
      setQuery("");
      setActiveIndex(-1);
    }
  };

  React.useEffect(() => {
    if (!open) return;
    if (searchable) {
      const timer = window.setTimeout(() => searchRef.current?.focus(), 0);
      return () => window.clearTimeout(timer);
    }
  }, [open, searchable]);

  React.useEffect(() => {
    if (!open || activeIndex < 0) return;
    const node = listRef.current?.querySelector<HTMLElement>(`[data-option-index="${activeIndex}"]`);
    node?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIndex]);

  const moveHighlight = (direction: 1 | -1) => {
    if (filtered.length === 0) return;
    let next = activeIndex;
    for (let step = 0; step < filtered.length; step++) {
      next = (next + direction + filtered.length) % filtered.length;
      if (!filtered[next]?.disabled) {
        setActiveIndex(next);
        return;
      }
    }
  };

  const commit = (option: SelectOption) => {
    if (option.disabled) return;
    onValueChange(option.value);
    setOpen(false);
    setQuery("");
  };

  const handleKeyDown = (event: React.KeyboardEvent) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      moveHighlight(1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      moveHighlight(-1);
    } else if (event.key === "Home") {
      event.preventDefault();
      const first = filtered.findIndex((o) => !o.disabled);
      if (first >= 0) setActiveIndex(first);
    } else if (event.key === "End") {
      event.preventDefault();
      for (let i = filtered.length - 1; i >= 0; i--) {
        if (!filtered[i]?.disabled) {
          setActiveIndex(i);
          break;
        }
      }
    } else if (event.key === "Enter") {
      const target = activeIndex >= 0 ? filtered[activeIndex] : filtered.find((o) => !o.disabled);
      if (target && !target.disabled) {
        event.preventDefault();
        commit(target);
      }
    }
  };

  const baseTriggerClass =
    variant === "inspector" ? "bs-inspector-select" : "bs-settings-select";

  const content = (
    <PopoverPrimitive.Content
      sideOffset={6}
      align={align}
      collisionPadding={8}
      onOpenAutoFocus={(event) => {
        if (searchable) {
          event.preventDefault();
          searchRef.current?.focus();
        }
      }}
      onKeyDown={handleKeyDown}
      className={cn(
        "bs-menu bs-glass-overlay overflow-hidden",
        contentClassName,
      )}
      style={{
        minWidth: "max(var(--radix-popover-trigger-width), 180px)",
        maxWidth: "min(360px, calc(100vw - 16px))",
      }}
    >
      {searchable && (
        <div className="relative mb-1">
          <Search
            className="pointer-events-none absolute left-2.5 top-1/2 size-3.5 -translate-y-1/2 text-[var(--text-tertiary)]"
            strokeWidth={1.75}
            aria-hidden="true"
          />
          <input
            ref={searchRef}
            type="text"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setActiveIndex(0);
            }}
            placeholder={searchPlaceholder}
            aria-label={searchPlaceholder}
            className="bs-settings-input w-full pl-8"
          />
        </div>
      )}

      <div
        ref={listRef}
        id={listboxId}
        role="listbox"
        aria-label={ariaLabel}
        onWheel={(event) => event.stopPropagation()}
        className="max-h-[260px] overflow-y-auto overscroll-contain"
      >
        {filtered.length === 0 ? (
          <div className="px-2 py-5 text-center text-[12px] text-[var(--text-tertiary)]">
            {emptyText}
          </div>
        ) : (
          grouped.map((group) => (
            <div key={group.name || "__default__"} role="group">
              {group.name ? <div className="bs-menu-label">{group.name}</div> : null}
              {group.items.map(({ option, flatIndex }) => {
                const isSelected = option.value === value;
                const isHighlighted = flatIndex === activeIndex;
                return (
                  <button
                    key={`${group.name}:${option.value}`}
                    type="button"
                    role="option"
                    aria-selected={isSelected}
                    disabled={option.disabled}
                    data-option-index={flatIndex}
                    data-highlighted={isHighlighted && !isSelected ? "" : undefined}
                    data-disabled={option.disabled ? "" : undefined}
                    onMouseEnter={() => {
                      if (!option.disabled) setActiveIndex(flatIndex);
                    }}
                    onClick={() => commit(option)}
                    className={cn(
                      "bs-menu-item w-full justify-between text-left cursor-pointer",
                      option.description && !inlineDescription ? "h-auto min-h-[30px] py-1.5" : undefined,
                      isSelected
                        ? "bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium"
                        : "hover:bg-[var(--menu-item-highlight)]",
                    )}
                  >
                    <OptionIcon icon={option.icon} />
                    <span className={cn("min-w-0 flex-1", inlineDescription && "flex items-center gap-3")}>
                      <span className="block truncate" title={inlineDescription ? option.label : undefined}>
                        {option.label}
                      </span>
                      {option.description ? (
                        <span
                          title={inlineDescription ? option.description : undefined}
                          className={cn(
                            "block truncate leading-tight text-[var(--text-tertiary)]",
                            inlineDescription
                              ? "ml-auto max-w-[55%] shrink-0 text-[11.5px]"
                              : "font-mono text-[10.5px]",
                          )}
                        >
                          {option.description}
                        </span>
                      ) : null}
                    </span>
                    {isSelected ? <Check className="size-3.5 shrink-0" strokeWidth={2} /> : null}
                  </button>
                );
              })}
            </div>
          ))
        )}
      </div>
    </PopoverPrimitive.Content>
  );

  return (
    <PopoverPrimitive.Root open={open} onOpenChange={handleOpenChange}>
      <PopoverPrimitive.Trigger asChild>
        <button
          ref={ref}
          id={id}
          type="button"
          role="combobox"
          aria-expanded={open}
          aria-haspopup="listbox"
          aria-controls={open ? listboxId : undefined}
          aria-label={ariaLabel}
          aria-labelledby={ariaLabelledBy}
          data-testid={dataTestId}
          disabled={disabled}
          className={cn(
            baseTriggerClass,
            "flex items-center justify-between gap-2 text-left cursor-pointer disabled:cursor-not-allowed",
            className,
          )}
        >
          <OptionIcon icon={selected?.icon} />
          <span
            className={cn(
              "min-w-0 truncate",
              selected?.icon && "flex-1",
              !selected && "text-[var(--text-tertiary)]",
            )}
          >
            {selected?.label ?? (value || placeholder)}
          </span>
          <ChevronDown
            className={cn(
              "size-3.5 shrink-0 opacity-60 transition-transform duration-150",
              open && "rotate-180",
            )}
            strokeWidth={1.75}
            aria-hidden="true"
          />
        </button>
      </PopoverPrimitive.Trigger>
      {portal ? <PopoverPrimitive.Portal>{content}</PopoverPrimitive.Portal> : content}
    </PopoverPrimitive.Root>
  );
});
