import { useEffect, useMemo, useState } from "react";
import { Select, type SelectOption } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { ExecutionEnvironmentView } from "../../lib/types";

/** Bot environment mode meaning the bot runs without any cloud computer. */
export const NO_COMPUTER_ENVIRONMENT_MODE = "headless_only";
const NO_COMPUTER_OPTION_VALUE = "__no_computer__";

export interface BotComputerSelection {
  environmentMode?: string;
  targetComputerId: string | null;
}

export interface BotComputerSettingProps {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  environmentMode?: string | null;
  assignedComputerId: string | null | undefined;
  onChange: (selection: BotComputerSelection) => Promise<void>;
}

export function BotComputerSetting({
  api,
  locale,
  isEnterprise,
  environmentMode,
  assignedComputerId,
  onChange,
}: BotComputerSettingProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [computers, setComputers] = useState<ExecutionEnvironmentView[]>([]);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!api?.listExecutionEnvironments) return;
    let active = true;
    void api
      .listExecutionEnvironments()
      .then((res) => {
        if (active) setComputers(res.computers ?? []);
      })
      .catch(() => {
        if (active) setComputers([]);
      });
    return () => {
      active = false;
    };
  }, [api, isEnterprise]);

  const noComputer = environmentMode === NO_COMPUTER_ENVIRONMENT_MODE;
  const defaultComputer = computers.find((c) => c.isDefault) ?? computers[0];
  const selected =
    !noComputer && assignedComputerId
      ? (computers.find((c) => c.id === assignedComputerId) ?? null)
      : null;
  const boundOffline =
    selected !== null &&
    (selected.lifecycleState !== "ready" ||
      selected.status === "degraded" ||
      selected.status === "unavailable");

  const computerOptions = useMemo<SelectOption[]>(() => {
    const list: SelectOption[] = [
      {
        value: "",
        label: defaultComputer
          ? tv("botSettingsComputerFollowDefaultNamed", {
              name: defaultComputer.name,
            })
          : t("botSettingsComputerFollowDefault"),
      },
      { value: NO_COMPUTER_OPTION_VALUE, label: t("botSettingsComputerNone") },
    ];
    for (const comp of computers) {
      const online = comp.lifecycleState === "ready" && comp.status === "ready";
      list.push({
        value: comp.id,
        label: `${comp.name} (${online ? t("botSettingsComputerOnline") : t("botSettingsComputerOffline")})`,
      });
    }
    return list;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [computers, defaultComputer, locale]);

  if (isEnterprise) {
    if (noComputer) {
      return (
        <div className="bs-inspector-settings-group">
          <h3 className="bs-inspector-settings-heading">{t("botSettingsComputerSection")}</h3>
          <p className="text-caption text-[var(--text-secondary)]">
            {t("botSettingsComputerNone")}
          </p>
        </div>
      );
    }
    const bound =
      computers.find((c) => c.id === assignedComputerId) ??
      computers.find((c) => c.isDefault) ??
      computers[0];
    if (!bound) return null;
    const online = bound.lifecycleState === "ready" && bound.status === "ready";
    return (
      <div className="bs-inspector-settings-group">
        <h3 className="bs-inspector-settings-heading">{t("botSettingsComputerSection")}</h3>
        <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2.5">
          <div className="text-body-sm font-medium text-[var(--text-primary)]">
            {bound.name || t("botSettingsComputerManaged")}
          </div>
          <div className="mt-0.5 text-caption text-[var(--text-secondary)]">
            {online ? t("botSettingsComputerOnline") : t("botSettingsComputerOffline")}
            {bound.notes ? ` · ${bound.notes}` : ""}
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="bs-inspector-settings-group">
      <h3 className="bs-inspector-settings-heading">{t("botSettingsComputerSection")}</h3>
      <Select
        variant="inspector"
        aria-label={t("botSettingsComputerSection")}
        disabled={saving}
        value={noComputer ? NO_COMPUTER_OPTION_VALUE : (assignedComputerId ?? "")}
        options={computerOptions}
        onValueChange={async (rawValue) => {
          const value = rawValue.trim();
          let selection: BotComputerSelection;
          if (value === NO_COMPUTER_OPTION_VALUE) {
            selection = {
              environmentMode: NO_COMPUTER_ENVIRONMENT_MODE,
              targetComputerId: null,
            };
          } else {
            selection = { targetComputerId: value || null };
            // Leaving "no computer" restores the default shared routing mode.
            if (noComputer) selection.environmentMode = "default_shared";
          }
          setSaving(true);
          setError(null);
          try {
            await onChange(selection);
          } catch (err) {
            setError(
              err instanceof Error && err.message
                ? err.message
                : t("botSettingsComputerUpdateFailed"),
            );
          } finally {
            setSaving(false);
          }
        }}
      />

      {noComputer && (
        <p className="text-caption text-[var(--text-secondary)]">
          {t("botSettingsComputerNoneHint")}
        </p>
      )}

      {boundOffline && selected && (
        <p
          role="status"
          className="rounded-[var(--radius-md)] bg-[var(--status-warning-bg)] px-2.5 py-2 text-caption text-[var(--status-warning-text)]"
        >
          {tv("botSettingsComputerBoundOffline", { name: selected.name })}
        </p>
      )}

      {error && (
        <p role="alert" className="text-caption text-[var(--status-danger-text)]">
          {error}
        </p>
      )}
    </div>
  );
}
