import { useMemo } from "react";
import { FolderKanban, X } from "lucide-react";
import { Badge, Select, type SelectOption } from "../../components/ui";
import type { EnterpriseClient } from "./client";
import { FieldLabel, useLoad, type EntT } from "./shared";
import type { ProjectSummaryView } from "./types";

interface BaseProps {
  client: EnterpriseClient;
  t: EntT;
  label?: string;
  disabled?: boolean;
  /** Optional preloaded project list so parent panels avoid redundant fetches. */
  projects?: ProjectSummaryView[];
  /** Include archived projects in the dropdown (default false; currently selected IDs remain visible). */
  includeArchived?: boolean;
  "data-testid"?: string;
}

export interface SingleProjectPickerProps extends BaseProps {
  multiple?: false;
  value: string;
  onChange: (projectId: string) => void;
  /** When true, prepend an empty option ("Any project" / "Unrestricted"). */
  allowEmpty?: boolean;
  emptyLabel?: string;
  placeholder?: string;
}

export interface MultiProjectPickerProps extends BaseProps {
  multiple: true;
  value: string[];
  onChange: (projectIds: string[]) => void;
  placeholder?: string;
}

export type ProjectPickerProps = SingleProjectPickerProps | MultiProjectPickerProps;

function projectOptionLabel(p: ProjectSummaryView, t: EntT): string {
  return p.status === "ARCHIVED" ? `${p.name} (${t("projectArchivedTag")})` : p.name;
}

/**
 * Reusable project space selector backed by `/api/enterprise/projects`.
 * Displays project names instead of raw UUIDs across delegation, auto-accept, and template flows.
 */
export function ProjectPicker(props: ProjectPickerProps) {
  const {
    client,
    t,
    label,
    disabled = false,
    projects: providedProjects,
    includeArchived = false,
    "data-testid": dataTestId,
  } = props;

  const loaded = useLoad(() => client.listProjects(), providedProjects === undefined, [client]);
  const allProjects = providedProjects ?? loaded.data ?? [];

  const selectableProjects = useMemo(() => {
    return allProjects.filter((p) => {
      if (p.myRole && p.myRole.trim().toUpperCase() === "GUEST") return false;
      if (!includeArchived && p.status === "ARCHIVED") return false;
      return true;
    });
  }, [allProjects, includeArchived]);

  const byId = useMemo(
    () => new Map(allProjects.map((p) => [p.projectId, p])),
    [allProjects],
  );

  if (props.multiple) {
    const selectedIds = props.value;
    const selectedSet = new Set(selectedIds);
    const availableOptions: SelectOption[] = selectableProjects
      .filter((p) => !selectedSet.has(p.projectId))
      .map((p) => ({
        value: p.projectId,
        label: projectOptionLabel(p, t),
        description: p.description ?? undefined,
        icon: <FolderKanban className="size-3.5 text-[var(--status-enterprise-fg)]" strokeWidth={1.75} />,
      }));

    return (
      <div data-testid={dataTestId ?? "project-picker-multi"} className="space-y-2">
        {label ? <FieldLabel>{label}</FieldLabel> : null}
        {selectedIds.length > 0 ? (
          <div className="flex flex-wrap gap-1.5" data-testid="project-picker-selected">
            {selectedIds.map((pid) => {
              const proj = byId.get(pid);
              const display = proj ? proj.name : pid;
              return (
                <Badge key={pid} tone="enterprise" size="sm" className="gap-1 pr-1">
                  <span className="max-w-[200px] truncate">{display}</span>
                  {!disabled ? (
                    <button
                      type="button"
                      aria-label={`${t("remove")} ${display}`}
                      onClick={() => props.onChange(selectedIds.filter((id) => id !== pid))}
                      className="inline-flex size-4 items-center justify-center rounded-full hover:bg-[var(--bg-surface-active)] cursor-pointer"
                    >
                      <X className="size-3" strokeWidth={2} />
                    </button>
                  ) : null}
                </Badge>
              );
            })}
          </div>
        ) : (
          <p className="text-[12px] text-[var(--text-tertiary)]">{t("anyProject")}</p>
        )}
        <Select
          value=""
          disabled={disabled || (loaded.loading && allProjects.length === 0)}
          aria-label={label ?? t("projectPickerAddProject")}
          placeholder={
            loaded.loading && allProjects.length === 0
              ? t("projectPickerLoading")
              : (props.placeholder ?? t("projectPickerAddProject"))
          }
          searchable
          searchPlaceholder={t("projectPickerSearchPlaceholder")}
          emptyText={t("projectPickerEmpty")}
          options={availableOptions}
          onValueChange={(nextId) => {
            if (!nextId || selectedSet.has(nextId)) return;
            props.onChange([...selectedIds, nextId]);
          }}
        />
      </div>
    );
  }

  const options: SelectOption[] = [];
  if (props.allowEmpty) {
    options.push({
      value: "",
      label: props.emptyLabel ?? t("projectPickerAnyOption"),
    });
  }
  for (const p of selectableProjects) {
    options.push({
      value: p.projectId,
      label: projectOptionLabel(p, t),
      description: p.description ?? undefined,
      icon: <FolderKanban className="size-3.5 text-[var(--status-enterprise-fg)]" strokeWidth={1.75} />,
    });
  }
  // Preserve an already-selected archived or legacy project ID so the dropdown displays it cleanly.
  if (props.value && !options.some((o) => o.value === props.value)) {
    const existing = byId.get(props.value);
    options.push({
      value: props.value,
      label: existing ? projectOptionLabel(existing, t) : props.value,
    });
  }

  return (
    <div data-testid={dataTestId ?? "project-picker"}>
      {label ? <FieldLabel>{label}</FieldLabel> : null}
      <Select
        value={props.value}
        onValueChange={props.onChange}
        disabled={disabled || (loaded.loading && allProjects.length === 0)}
        aria-label={label ?? t("projectPickerPlaceholder")}
        placeholder={
          loaded.loading && allProjects.length === 0
            ? t("projectPickerLoading")
            : (props.placeholder ?? t("projectPickerPlaceholder"))
        }
        searchable
        searchPlaceholder={t("projectPickerSearchPlaceholder")}
        emptyText={t("projectPickerEmpty")}
        options={options}
      />
    </div>
  );
}
