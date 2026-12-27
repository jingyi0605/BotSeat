/**
 * Spec 005.4 — Built-in tool catalog helpers for the Settings "Tools & Permissions" page.
 *
 * Block state is stored in `TaskConfiguration.disabledToolIdentifiers` (Spec 005.3) using the
 * same identifier rules as `botseat_core::subagent::task_config::canonical_tool_identifier`.
 * Localized titles live in `src/i18n/builtin-tools.ts`.
 */
import { BUILTIN_TOOL_GROUPS, type BuiltinToolGroup } from "../../i18n/builtin-tools";

export {
  BUILTIN_TOOL_GROUPS,
  HIDDEN_BUILTIN_TOOLS,
  type BuiltinToolEntry,
  type BuiltinToolGroup,
  type BuiltinToolText,
} from "../../i18n/builtin-tools";

/** Mirror of `canonical_tool_identifier` (Rust). */
export function builtinToolIdentifier(name: string): string {
  if (name === "Computer") return "OPENAI_COMPUTER_USE";
  return name.replace(/[^A-Za-z0-9]/g, "_").toUpperCase();
}

/** Mirror of `camel_to_screaming_snake` (Rust), e.g. `WebSearch` → `WEB_SEARCH`. */
function camelToScreamingSnake(name: string): string {
  let out = "";
  const chars = [...name];
  chars.forEach((c, i) => {
    if (!/[A-Za-z0-9]/.test(c)) {
      if (out && !out.endsWith("_")) out += "_";
      return;
    }
    if (/[A-Z]/.test(c) && i > 0) {
      const prev = chars[i - 1];
      const next = chars[i + 1];
      const nextIsLower = next !== undefined && /[a-z]/.test(next);
      if (
        (/[a-z0-9]/.test(prev) || (/[A-Z]/.test(prev) && nextIsLower)) &&
        !out.endsWith("_")
      ) {
        out += "_";
      }
    }
    out += c.toUpperCase();
  });
  return out;
}

/** Every stored identifier that blocks `name` (canonical, snake alias, `Computer` alias). */
export function builtinToolAliases(name: string): string[] {
  const ids = new Set([builtinToolIdentifier(name), camelToScreamingSnake(name)]);
  if (name === "Computer") ids.add("COMPUTER");
  return [...ids];
}

export function isBuiltinToolBlocked(name: string, disabled: ReadonlyArray<string>): boolean {
  return builtinToolAliases(name).some((id) => disabled.includes(id));
}

/** Return the next disabled list with `name` blocked (canonical ID) or allowed (all aliases removed). */
export function setBuiltinToolBlocked(
  name: string,
  blocked: boolean,
  disabled: ReadonlyArray<string>,
): string[] {
  const aliases = builtinToolAliases(name);
  const rest = disabled.filter((id) => !aliases.includes(id));
  return blocked ? [...rest, builtinToolIdentifier(name)] : rest;
}

/** Identifiers that correspond to a listed built-in tool (used to hide them from "Advanced"). */
export function catalogIdentifierSet(): Set<string> {
  const ids = new Set<string>();
  for (const g of BUILTIN_TOOL_GROUPS) {
    for (const t of g.tools) builtinToolAliases(t.name).forEach((id) => ids.add(id));
  }
  return ids;
}

export function visibleBuiltinToolGroups(isEnterprise: boolean): BuiltinToolGroup[] {
  return BUILTIN_TOOL_GROUPS.filter((g) => isEnterprise || !g.enterpriseOnly);
}
