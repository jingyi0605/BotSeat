/**
 * Spec 005.4 smart mode — personal spaces start with every built-in ability allowed and
 * plugin tools on the server defaults (read = allow, write = ask, loading = auto). Any
 * stored deviation means the user is managing permissions themselves ("custom").
 */
import type { LazyToolEntry } from "../../lib/types";
import { BUILTIN_TOOL_GROUPS, catalogIdentifierSet, isBuiltinToolBlocked } from "./builtinToolCatalog";
import type { TaskToolFields } from "./taskSettingsMerge";

export type ToolPermissionView = "smart" | "custom";

export const SMART_TOOL_FIELDS: TaskToolFields = {
  graphicalAvailable: true,
  disabledToolIdentifiers: [],
};

/**
 * Number of built-in settings that differ from smart mode, counted the way the page shows
 * them: blocked catalog switches (aliases collapse into one) plus extra "Advanced" IDs plus
 * the graphical switch.
 */
export function builtinCustomCount(fields: TaskToolFields): number {
  const ids = fields.disabledToolIdentifiers;
  const blockedSwitches = BUILTIN_TOOL_GROUPS.flatMap((g) => g.tools).filter((tool) =>
    isBuiltinToolBlocked(tool.name, ids),
  ).length;
  const known = catalogIdentifierSet();
  const extraIds = new Set(ids.filter((id) => !known.has(id))).size;
  return blockedSwitches + extraIds + (fields.graphicalAvailable ? 0 : 1);
}

/** Server default approval (mirrors `plugin_center` in botseat-server). */
function defaultApproval(tool: LazyToolEntry): "allow" | "ask" {
  const pluginKey = tool.pluginKey ?? tool.name.split(":")[0];
  return tool.access === "read" || pluginKey === "whatsapp" ? "allow" : "ask";
}

/**
 * Whether the owner stored their own approval or loading choice for a plugin tool.
 * Older servers omit the flags, so fall back to comparing against the defaults.
 */
export function isPluginToolCustomized(tool: LazyToolEntry): boolean {
  const approval = tool.approvalCustomized ?? tool.approval !== defaultApproval(tool);
  const loading = tool.catalogModeCustomized ?? tool.catalogMode !== "auto";
  return approval || loading;
}
