/**
 * Spec 005.4 — Read-modify-write helpers for `PATCH /api/server-settings/tasks`.
 *
 * The task settings endpoint replaces the whole configuration, while its fields are now
 * edited on two pages ("Tools & Permissions" and "Model"). Each page fetches the latest
 * stored value and only overrides the fields it owns.
 */
import type { ExecutorProfile, TaskConfiguration } from "../../lib/types";

export interface TaskToolFields {
  graphicalAvailable: boolean;
  disabledToolIdentifiers: string[];
}

export interface TaskProfileFields {
  executorProfiles: ExecutorProfile[];
  defaultExecutorProfile: string;
}

/** Payload for the "Tools & Permissions" page: keeps stored executor profiles untouched. */
export function mergeToolFields(
  latest: TaskConfiguration,
  fields: TaskToolFields,
  isEnterprise: boolean,
): TaskConfiguration {
  if (isEnterprise) {
    return { executorProfiles: [], ...fields };
  }
  return {
    executorProfiles: latest.executorProfiles ?? [],
    ...(latest.defaultExecutorProfile
      ? { defaultExecutorProfile: latest.defaultExecutorProfile }
      : {}),
    ...fields,
  };
}

/** Payload for the "Model" page: keeps stored tool switches untouched. */
export function mergeProfileFields(
  latest: TaskConfiguration,
  fields: TaskProfileFields,
): TaskConfiguration {
  return {
    executorProfiles: fields.executorProfiles,
    ...(fields.defaultExecutorProfile
      ? { defaultExecutorProfile: fields.defaultExecutorProfile }
      : {}),
    graphicalAvailable: latest.graphicalAvailable !== false,
    disabledToolIdentifiers: latest.disabledToolIdentifiers ?? [],
  };
}
