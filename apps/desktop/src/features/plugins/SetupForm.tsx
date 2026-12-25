import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { Badge, Button, Switch } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import { usePluginToast } from "./PluginToast";
import { localizeSetupField } from "./setupLocale";
import type {
  ConfigureConnectionRequest,
  PluginSecretEdit,
  PluginSecretEditMode,
  PluginSetupField,
} from "../../lib/types";

export interface SetupFormProps {
  connectionId: string;
  fields: PluginSetupField[];
  values: Record<string, unknown>;
  secretsConfigured: Record<string, boolean>;
  instructions?: string | null;
  locale: Locale;
  disabled?: boolean;
  busy?: boolean;
  focusRequired?: boolean;
  onSave: (req: ConfigureConnectionRequest) => Promise<void>;
}

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

function stringValue(val: unknown): string {
  if (typeof val === "string") return val;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return "";
}

function isBooleanField(field: PluginSetupField): boolean {
  const fmt = field.format?.trim().toLowerCase();
  if (fmt === "boolean") return true;
  if (fmt) return false;
  if (typeof field.default === "boolean") return true;
  if (typeof field.default === "string") {
    const d = field.default.trim().toLowerCase();
    return d === "true" || d === "false";
  }
  return false;
}

function parseBooleanSetting(val: unknown): boolean {
  if (typeof val === "boolean") return val;
  if (typeof val === "number") return val !== 0;
  if (typeof val !== "string") return false;
  const normalized = val.trim().toLowerCase();
  return normalized === "true" || normalized === "1" || normalized === "yes" || normalized === "on";
}

function isLocalNetworkHost(hostname: string): boolean {
  const host = hostname.toLowerCase().replace(/^\[|\]$/g, "");
  if (host === "localhost" || host === "::1" || host.endsWith(".local")) return true;
  if (/^127\./.test(host) || /^10\./.test(host) || /^192\.168\./.test(host)) return true;
  if (/^f[cd][0-9a-f]{2}:/.test(host)) return true;
  const m = /^172\.(\d+)\./.exec(host);
  return m !== null && Number(m[1]) >= 16 && Number(m[1]) <= 31;
}

function validateFormat(format: string | null | undefined, value: string): AppMessageKey | null {
  if (!format || !value) return null;
  const normalized = format.toLowerCase();
  if (normalized === "https-origin") {
    if (/[\s\u0000-\u001f\u007f\\?#]/.test(value) || !/^https:\/\//i.test(value)) {
      return "pcConnFieldInvalidUrl";
    }
    try {
      const parsed = new URL(value);
      if (
        parsed.protocol !== "https:" ||
        parsed.username ||
        parsed.password ||
        !parsed.hostname ||
        (parsed.pathname !== "/" && parsed.pathname !== "") ||
        parsed.search ||
        parsed.hash
      ) {
        return "pcConnFieldInvalidUrl";
      }
      return null;
    } catch {
      return "pcConnFieldInvalidUrl";
    }
  }
  if (normalized === "mcp-url") {
    if (value.includes("#")) return "pcConnFieldInvalidUrl";
    try {
      const parsed = new URL(value);
      if (parsed.username || parsed.password) return "pcConnFieldInvalidUrl";
      if (
        parsed.protocol !== "https:" &&
        !(parsed.protocol === "http:" && isLocalNetworkHost(parsed.hostname))
      ) {
        return "pcConnFieldInvalidUrl";
      }
      return null;
    } catch {
      return "pcConnFieldInvalidUrl";
    }
  }
  if (normalized === "url" || normalized === "uri") {
    try {
      const parsed = new URL(value);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
        return "pcConnFieldInvalidUrl";
      }
      return null;
    } catch {
      return "pcConnFieldInvalidUrl";
    }
  }
  if (normalized === "email") {
    return EMAIL_RE.test(value) ? null : "pcConnFieldInvalidEmail";
  }
  return null;
}

/** Scrub any user-entered secret strings from error text so secrets never appear in UI messages. */
function redactErrorMessage(raw: string, secrets: string[]): string {
  let out = raw;
  for (const s of secrets) {
    if (s && s.length >= 3) {
      out = out.split(s).join("[REDACTED]");
    }
  }
  return out;
}

/**
 * Check whether all required fields declared by the manifest are currently satisfied
 * by the saved connection values and configured secrets.
 */
export function areRequiredFieldsConfigured(
  fields: PluginSetupField[],
  values: Record<string, unknown>,
  secretsConfigured: Record<string, boolean>,
): boolean {
  for (const field of fields) {
    if (!field.required) continue;
    if (field.secret) {
      if (!secretsConfigured[field.name]) return false;
    } else {
      const raw = values[field.name] ?? field.default;
      if (!stringValue(raw).trim()) return false;
    }
  }
  return true;
}

/**
 * Manifest-driven connection setup form (Spec 010.1 Req 1).
 * Never echoes stored secrets; submits secret fields using keep/replace/clear semantics.
 */
export function SetupForm({
  connectionId,
  fields,
  values,
  secretsConfigured,
  instructions,
  locale,
  disabled = false,
  busy = false,
  focusRequired = false,
  onSave,
}: SetupFormProps) {
  const t = useCallback((key: AppMessageKey) => translate(locale, key), [locale]);
  const { showToast, dismissToast, toastPortal } = usePluginToast(locale);

  const initialDraftValues = useMemo(() => {
    const out: Record<string, string> = {};
    for (const f of fields) {
      if (f.secret) continue;
      const saved = values[f.name];
      out[f.name] = saved !== undefined && saved !== null ? stringValue(saved) : stringValue(f.default);
    }
    return out;
  }, [fields, values]);

  const [draftValues, setDraftValues] = useState<Record<string, string>>(initialDraftValues);
  const [secretDrafts, setSecretDrafts] = useState<Record<string, string>>({});
  const [secretModes, setSecretModes] = useState<Record<string, PluginSecretEditMode>>({});
  const [fieldErrors, setFieldErrors] = useState<Record<string, string>>({});

  const inputRefs = useRef<Record<string, HTMLInputElement | null>>({});

  // Reset transient form feedback/secret drafts ONLY when switching connections (P0-4)
  useEffect(() => {
    setSecretDrafts({});
    setSecretModes({});
    setFieldErrors({});
  }, [connectionId]);

  // Sync non-secret drafts when saved values refresh without wiping `savedNotice`
  useEffect(() => {
    setDraftValues(initialDraftValues);
  }, [initialDraftValues]);

  // Focus first incomplete required field when requested (Req 7.1 / 7.2)
  useEffect(() => {
    if (!focusRequired) return;
    const firstMissing = fields.find((f) => {
      if (!f.required) return false;
      if (f.secret) return !secretsConfigured[f.name];
      const current = values[f.name] ?? f.default;
      return !stringValue(current).trim();
    });
    if (firstMissing) {
      inputRefs.current[firstMissing.name]?.focus();
    }
  }, [focusRequired, fields, values, secretsConfigured]);

  if (fields.length === 0) {
    return null;
  }

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (disabled || busy) return;

    const nextErrors: Record<string, string> = {};
    for (const field of fields) {
      if (field.secret) {
        const mode = secretModes[field.name] ?? "keep";
        const typed = secretDrafts[field.name] ?? "";
        const hasValue =
          mode === "replace"
            ? typed.trim().length > 0
            : mode === "clear"
              ? false
              : Boolean(secretsConfigured[field.name]);
        if (field.required && !hasValue) {
          nextErrors[field.name] = t("pcConnFieldRequired");
        } else if (mode === "replace" && typed.trim()) {
          const fmtErr = validateFormat(field.format, typed.trim());
          if (fmtErr) nextErrors[field.name] = t(fmtErr);
        }
      } else {
        const raw = (draftValues[field.name] ?? "").trim();
        if (field.required && !raw) {
          nextErrors[field.name] = t("pcConnFieldRequired");
        } else if (raw) {
          const fmtErr = validateFormat(field.format, raw);
          if (fmtErr) nextErrors[field.name] = t(fmtErr);
        }
      }
    }

    if (Object.keys(nextErrors).length > 0) {
      setFieldErrors(nextErrors);
      return;
    }

    const reqValues: Record<string, unknown> = {};
    const reqSecrets: Record<string, PluginSecretEdit> = {};
    for (const field of fields) {
      if (field.secret) {
        const mode = secretModes[field.name] ?? "keep";
        const typed = secretDrafts[field.name] ?? "";
        if (mode === "clear") {
          reqSecrets[field.name] = { mode: "clear" };
        } else if (mode === "replace" && typed.length > 0) {
          reqSecrets[field.name] = { mode: "replace", value: typed };
        } else {
          reqSecrets[field.name] = { mode: "keep" };
        }
      } else if (isBooleanField(field)) {
        reqValues[field.name] = parseBooleanSetting(draftValues[field.name]) ? "true" : "false";
      } else {
        const raw = (draftValues[field.name] ?? "").trim();
        if (raw.length > 0) {
          reqValues[field.name] = raw;
        }
      }
    }

    setFieldErrors({});
    dismissToast();
    try {
      await onSave({ values: reqValues, secrets: reqSecrets });
      // Wipe entered secrets immediately after successful save
      setSecretDrafts({});
      setSecretModes({});
      showToast("success", t("pcConnSaved"));
    } catch (err) {
      const rawMsg = err instanceof Error ? err.message : String(err);
      showToast("danger", redactErrorMessage(rawMsg, Object.values(secretDrafts)));
    }
  };

  return (
    <form className="bs-plugin-conn-form" onSubmit={(e) => void handleSubmit(e)} noValidate>
      {instructions && (
        <p className="text-caption text-[var(--text-secondary)] leading-relaxed">{instructions}</p>
      )}
      <div className="bs-plugin-conn-fields-grid">
      {fields.map((field) => {
        const inputId = `conn-${connectionId}-${field.name}`;
        const { label, description, placeholder } = localizeSetupField(field, locale);
        const err = fieldErrors[field.name];
        if (field.secret) {
          const configured = Boolean(secretsConfigured[field.name]);
          const mode = secretModes[field.name] ?? "keep";
          const draft = secretDrafts[field.name] ?? "";
          const clearing = mode === "clear";
          return (
            <div key={field.name} className="bs-plugin-conn-field">
              <div className="bs-plugin-conn-field-head">
                <label
                  htmlFor={inputId}
                  className="text-caption font-medium text-[var(--text-secondary)]"
                >
                  {label}
                  {field.required && (
                    <span className="ml-0.5 text-[var(--status-danger-fg)]" aria-hidden="true">
                      *
                    </span>
                  )}
                </label>
                <div className="flex items-center gap-1.5">
                  {configured && !clearing && (
                    <Badge size="sm" tone="success">
                      {t("pcConnSecretConfigured")}
                    </Badge>
                  )}
                  {configured && (
                    <button
                      type="button"
                      className="text-micro text-[var(--text-secondary)] hover:text-[var(--text-primary)] underline-offset-2 hover:underline"
                      disabled={disabled || busy}
                      onClick={() => {
                        setFieldErrors((prev) => {
                          const copy = { ...prev };
                          delete copy[field.name];
                          return copy;
                        });
                        if (clearing) {
                          setSecretModes((prev) => ({ ...prev, [field.name]: "keep" }));
                        } else {
                          setSecretDrafts((prev) => ({ ...prev, [field.name]: "" }));
                          setSecretModes((prev) => ({ ...prev, [field.name]: "clear" }));
                        }
                      }}
                    >
                      {clearing ? t("pcConnSecretUndoClear") : t("pcConnSecretClear")}
                    </button>
                  )}
                </div>
              </div>
              <input
                ref={(el) => {
                  inputRefs.current[field.name] = el;
                }}
                id={inputId}
                type="password"
                autoComplete="new-password"
                disabled={disabled || busy || clearing}
                className="bs-plugin-conn-input"
                aria-invalid={Boolean(err)}
                value={draft}
                placeholder={
                  clearing
                    ? t("pcConnSecretWillClear")
                    : configured
                      ? t("pcConnSecretPlaceholderConfigured")
                      : t("pcConnSecretPlaceholderEmpty")
                }
                onChange={(e) => {
                  const val = e.target.value;
                  setSecretDrafts((prev) => ({ ...prev, [field.name]: val }));
                  setSecretModes((prev) => ({
                    ...prev,
                    [field.name]: val.length > 0 ? "replace" : "keep",
                  }));
                  if (err) {
                    setFieldErrors((prev) => {
                      const copy = { ...prev };
                      delete copy[field.name];
                      return copy;
                    });
                  }
                }}
              />
              {description && (
                <span className="text-micro text-[var(--text-tertiary)]">{description}</span>
              )}
              {err && (
                <span role="alert" className="text-micro text-[var(--status-danger-fg)]">
                  {err}
                </span>
              )}
            </div>
          );
        }

        const val = draftValues[field.name] ?? "";
        if (isBooleanField(field)) {
          const checked = parseBooleanSetting(val);
          return (
            <div key={field.name} className="bs-plugin-conn-field">
              <div className="bs-plugin-conn-field-head">
                <label
                  htmlFor={inputId}
                  className="text-caption font-medium text-[var(--text-secondary)]"
                >
                  {label}
                  {field.required && (
                    <span className="ml-0.5 text-[var(--status-danger-fg)]" aria-hidden="true">
                      *
                    </span>
                  )}
                </label>
              </div>
              <div className="bs-plugin-conn-switch-row">
                <Switch
                  id={inputId}
                  checked={checked}
                  ariaLabel={label}
                  disabled={disabled || busy}
                  onCheckedChange={(next) => {
                    setDraftValues((prev) => ({
                      ...prev,
                      [field.name]: next ? "true" : "false",
                    }));
                    if (err) {
                      setFieldErrors((prev) => {
                        const copy = { ...prev };
                        delete copy[field.name];
                        return copy;
                      });
                    }
                  }}
                />
              </div>
              {description && (
                <span className="text-micro text-[var(--text-tertiary)]">{description}</span>
              )}
              {err && (
                <span role="alert" className="text-micro text-[var(--status-danger-fg)]">
                  {err}
                </span>
              )}
            </div>
          );
        }

        const inputType =
          field.format === "email"
            ? "email"
            : field.format === "url" ||
                field.format === "mcp-url" ||
                field.format === "https-origin"
              ? "url"
              : "text";

        return (
          <div key={field.name} className="bs-plugin-conn-field">
            <label
              htmlFor={inputId}
              className="text-caption font-medium text-[var(--text-secondary)]"
            >
              {label}
              {field.required && (
                <span className="ml-0.5 text-[var(--status-danger-fg)]" aria-hidden="true">
                  *
                </span>
              )}
            </label>
            <input
              ref={(el) => {
                inputRefs.current[field.name] = el;
              }}
              id={inputId}
              type={inputType}
              disabled={disabled || busy}
              className="bs-plugin-conn-input"
              aria-invalid={Boolean(err)}
              value={val}
              placeholder={placeholder}
              onChange={(e) => {
                setDraftValues((prev) => ({ ...prev, [field.name]: e.target.value }));
                if (err) {
                  setFieldErrors((prev) => {
                    const copy = { ...prev };
                    delete copy[field.name];
                    return copy;
                  });
                }
              }}
            />
            {description && (
              <span className="text-micro text-[var(--text-tertiary)]">{description}</span>
            )}
            {err && (
              <span role="alert" className="text-micro text-[var(--status-danger-fg)]">
                {err}
              </span>
            )}
          </div>
        );
      })}
      </div>

      <div className="flex justify-end">
        <Button type="submit" size="xs" variant="secondary" loading={busy} disabled={disabled}>
          {t("pcConnSave")}
        </Button>
      </div>
      {toastPortal}
    </form>
  );
}
