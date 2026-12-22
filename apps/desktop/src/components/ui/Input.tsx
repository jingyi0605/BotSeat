import * as React from "react";
import { AlertCircle, Eye, EyeOff, Search, X } from "lucide-react";
import { cn } from "../../lib/cn";

/* --------------------------------------------------------------------------
 * Shared helpers
 * ------------------------------------------------------------------------ */

function assignRef<T>(ref: React.Ref<T> | undefined, value: T | null) {
  if (typeof ref === "function") ref(value);
  else if (ref) (ref as React.MutableRefObject<T | null>).current = value;
}

function hasText(value: unknown): boolean {
  return value !== undefined && value !== null && String(value).length > 0;
}

interface FieldChromeProps {
  id: string;
  label?: React.ReactNode;
  hint?: React.ReactNode;
  error?: string;
  className?: string;
  children: React.ReactNode;
}

function FieldChrome({ id, label, hint, error, className, children }: FieldChromeProps) {
  return (
    <div className={cn("w-full", className)}>
      {label && (
        <label htmlFor={id} className="bs-field-label">
          {label}
        </label>
      )}
      {children}
      {error ? (
        <p id={`${id}-error`} className="bs-field-error" role="alert">
          <AlertCircle strokeWidth={2} aria-hidden="true" />
          {error}
        </p>
      ) : hint ? (
        <p id={`${id}-hint`} className="bs-field-hint">
          {hint}
        </p>
      ) : null}
    </div>
  );
}

function describedBy(id: string, error?: string, hint?: React.ReactNode, extra?: string) {
  const ids = [error ? `${id}-error` : hint ? `${id}-hint` : undefined, extra].filter(Boolean);
  return ids.length ? ids.join(" ") : undefined;
}

/* --------------------------------------------------------------------------
 * Input
 * ------------------------------------------------------------------------ */

export interface InputProps extends Omit<React.InputHTMLAttributes<HTMLInputElement>, "size"> {
  /** 32px height instead of the default 36px. */
  compact?: boolean;
  label?: React.ReactNode;
  hint?: React.ReactNode;
  error?: string;
  leftIcon?: React.ReactNode;
  /** Trailing adornment, e.g. a unit suffix, visibility toggle or action. */
  rightSlot?: React.ReactNode;
  /** Shows a one-tap clear affordance whenever the field has text. */
  clearable?: boolean;
  onClear?: () => void;
  clearLabel?: string;
  /** Class applied to the root wrapper (label + field + message). */
  className?: string;
  /** Class applied to the bordered field frame. */
  fieldClassName?: string;
}

export const Input = React.forwardRef<HTMLInputElement, InputProps>(function Input(
  {
    className,
    fieldClassName,
    compact = false,
    label,
    hint,
    error,
    leftIcon,
    rightSlot,
    clearable = false,
    onClear,
    clearLabel = "Clear",
    id: idProp,
    disabled,
    value,
    defaultValue,
    onChange,
    "aria-describedby": ariaDescribedBy,
    ...props
  },
  ref,
) {
  const autoId = React.useId();
  const id = idProp ?? autoId;
  const innerRef = React.useRef<HTMLInputElement | null>(null);
  const controlled = value !== undefined;
  const [uncontrolledHasText, setUncontrolledHasText] = React.useState(() => hasText(defaultValue));
  const showClear = clearable && !disabled && (controlled ? hasText(value) : uncontrolledHasText);

  const handleChange = (event: React.ChangeEvent<HTMLInputElement>) => {
    if (!controlled) setUncontrolledHasText(event.target.value.length > 0);
    onChange?.(event);
  };

  const handleClear = () => {
    const el = innerRef.current;
    if (!controlled && el) {
      el.value = "";
      setUncontrolledHasText(false);
    }
    onClear?.();
    el?.focus();
  };

  const trailing =
    showClear || rightSlot ? (
      <span className="bs-input-slot">
        {showClear && (
          <button
            type="button"
            className="bs-input-affordance"
            data-round=""
            aria-label={clearLabel}
            onClick={handleClear}
          >
            <X aria-hidden="true" />
          </button>
        )}
        {rightSlot}
      </span>
    ) : null;

  return (
    <FieldChrome id={id} label={label} hint={hint} error={error} className={className}>
      <div
        className={cn("bs-input", fieldClassName)}
        data-size={compact ? "sm" : "md"}
        data-invalid={error ? "" : undefined}
        data-disabled={disabled ? "" : undefined}
        data-has-left={leftIcon ? "" : undefined}
        data-has-right={trailing ? "" : undefined}
      >
        {leftIcon && (
          <span className="bs-input-icon" aria-hidden="true">
            {leftIcon}
          </span>
        )}
        <input
          ref={(el) => {
            innerRef.current = el;
            assignRef(ref, el);
          }}
          id={id}
          disabled={disabled}
          value={value}
          defaultValue={defaultValue}
          onChange={handleChange}
          aria-invalid={error ? true : undefined}
          aria-describedby={describedBy(id, error, hint, ariaDescribedBy)}
          className="bs-input-el"
          {...props}
        />
        {trailing}
      </div>
    </FieldChrome>
  );
});

/* --------------------------------------------------------------------------
 * PasswordInput — masked credential field with reveal toggle
 * ------------------------------------------------------------------------ */

export interface PasswordInputProps extends Omit<InputProps, "type"> {
  showLabel?: string;
  hideLabel?: string;
}

export const PasswordInput = React.forwardRef<HTMLInputElement, PasswordInputProps>(function PasswordInput(
  { showLabel = "Show password", hideLabel = "Hide password", rightSlot, ...props },
  ref,
) {
  const [visible, setVisible] = React.useState(false);
  return (
    <Input
      ref={ref}
      type={visible ? "text" : "password"}
      autoComplete="current-password"
      spellCheck={false}
      rightSlot={
        <>
          {rightSlot}
          <button
            type="button"
            className="bs-input-affordance"
            aria-label={visible ? hideLabel : showLabel}
            aria-pressed={visible}
            onClick={() => setVisible((v) => !v)}
            disabled={props.disabled}
          >
            {visible ? <EyeOff strokeWidth={1.75} aria-hidden="true" /> : <Eye strokeWidth={1.75} aria-hidden="true" />}
          </button>
        </>
      }
      {...props}
    />
  );
});

/* --------------------------------------------------------------------------
 * SearchInput — sunken well + ⌘K keycap; the keycap's right inset equals
 * its vertical inset (6px) so the cap sits optically centred in the well.
 * ------------------------------------------------------------------------ */

export interface SearchInputProps
  extends Omit<React.InputHTMLAttributes<HTMLInputElement>, "type" | "size"> {
  shortcutHint?: string;
  size?: "sm" | "md";
  onClear?: () => void;
  clearLabel?: string;
  /** Class applied to the field frame. */
  className?: string;
}

export const SearchInput = React.forwardRef<HTMLInputElement, SearchInputProps>(function SearchInput(
  {
    className,
    shortcutHint = "⌘K",
    size = "sm",
    onClear,
    clearLabel = "Clear search",
    value,
    defaultValue,
    onChange,
    onKeyDown,
    disabled,
    ...props
  },
  ref,
) {
  const innerRef = React.useRef<HTMLInputElement | null>(null);
  const controlled = value !== undefined;
  const [uncontrolledHasText, setUncontrolledHasText] = React.useState(() => hasText(defaultValue));
  const filled = controlled ? hasText(value) : uncontrolledHasText;

  const clear = () => {
    const el = innerRef.current;
    if (!controlled && el) {
      el.value = "";
      setUncontrolledHasText(false);
    }
    onClear?.();
    el?.focus();
  };

  return (
    <div
      className={cn("bs-input bs-search", className)}
      data-size={size}
      data-disabled={disabled ? "" : undefined}
      data-has-left=""
      data-has-right=""
    >
      <span className="bs-input-icon" aria-hidden="true">
        <Search strokeWidth={1.9} />
      </span>
      <input
        ref={(el) => {
          innerRef.current = el;
          assignRef(ref, el);
        }}
        type="search"
        value={value}
        defaultValue={defaultValue}
        disabled={disabled}
        onChange={(event) => {
          if (!controlled) setUncontrolledHasText(event.target.value.length > 0);
          onChange?.(event);
        }}
        onKeyDown={(event) => {
          if (event.key === "Escape" && filled) {
            event.preventDefault();
            clear();
          }
          onKeyDown?.(event);
        }}
        className="bs-input-el"
        {...props}
      />
      <span className="bs-input-slot">
        {filled ? (
          <button
            type="button"
            className="bs-input-affordance"
            data-round=""
            aria-label={clearLabel}
            onClick={clear}
          >
            <X aria-hidden="true" />
          </button>
        ) : (
          shortcutHint && (
            <kbd className="bs-kbd" aria-hidden="true">
              {shortcutHint}
            </kbd>
          )
        )}
      </span>
    </div>
  );
});

/* --------------------------------------------------------------------------
 * Textarea
 * ------------------------------------------------------------------------ */

export interface TextareaProps extends React.TextareaHTMLAttributes<HTMLTextAreaElement> {
  label?: React.ReactNode;
  hint?: React.ReactNode;
  error?: string;
  /** Class applied to the root wrapper. */
  className?: string;
  /** Class applied to the textarea frame itself. */
  fieldClassName?: string;
}

export const Textarea = React.forwardRef<HTMLTextAreaElement, TextareaProps>(function Textarea(
  {
    className,
    fieldClassName,
    label,
    hint,
    error,
    id: idProp,
    disabled,
    "aria-describedby": ariaDescribedBy,
    ...props
  },
  ref,
) {
  const autoId = React.useId();
  const id = idProp ?? autoId;
  return (
    <FieldChrome id={id} label={label} hint={hint} error={error} className={className}>
      <textarea
        ref={ref}
        id={id}
        disabled={disabled}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy(id, error, hint, ariaDescribedBy)}
        data-invalid={error ? "" : undefined}
        data-disabled={disabled ? "" : undefined}
        className={cn("bs-input bs-textarea", fieldClassName)}
        {...props}
      />
    </FieldChrome>
  );
});
