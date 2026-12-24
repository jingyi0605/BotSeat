import type { BotRoutine, BotSummary } from "./types";

export interface BotTemplateRecipeExport {
  version: 1;
  exportedAt: string;
  profile: {
    name: string;
    title?: string;
    description: string;
    instructions: string;
    avatarShape?: string;
    avatarColor?: string;
  };
  routines: Array<{
    name: string;
    prompt: string;
    scheduleKind: string;
    cronExpressions: string[];
    intervalSeconds?: number | null;
    enabled: boolean;
  }>;
  memory: Array<{ kind: "profile" | "log"; content: string }>;
  skills: Array<{ name: string; description?: string; content: string }>;
}

/**
 * Builds a clean, portable Bot template recipe JSON.
 * Never exports secrets, private memories, computer bindings, or model overrides (ensuring both
 * personal sharing safety and strict enterprise Hub compliance).
 */
export function buildBotTemplateRecipe(
  bot: BotSummary,
  routines: readonly BotRoutine[],
): BotTemplateRecipeExport {
  return {
    version: 1,
    exportedAt: new Date().toISOString(),
    profile: {
      name: bot.name,
      ...(bot.title ? { title: bot.title } : {}),
      description: bot.description ?? "",
      instructions: bot.instructions ?? "",
      ...(bot.icon ? { avatarShape: bot.icon } : {}),
      ...(bot.color ? { avatarColor: bot.color } : {}),
    },
    routines: routines.map((r) => ({
      name: r.name,
      prompt: r.prompt ?? "",
      scheduleKind: r.scheduleKind,
      cronExpressions: [...r.cronExpressions],
      intervalSeconds: r.intervalSeconds ?? null,
      enabled: r.enabled,
    })),
    memory: [],
    skills: [],
  };
}

export function downloadBotTemplateJson(
  bot: BotSummary,
  routines: readonly BotRoutine[],
): BotTemplateRecipeExport {
  const recipe = buildBotTemplateRecipe(bot, routines);
  const safeName =
    bot.name
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9\u4e00-\u9fa5_-]+/g, "-")
      .replace(/^-+|-+$/g, "") || "bot";
  const blob = new Blob([JSON.stringify(recipe, null, 2)], { type: "application/json" });
  const url = URL.createObjectURL(blob);
  try {
    const link = document.createElement("a");
    link.href = url;
    link.download = `${safeName}-template.json`;
    document.body.appendChild(link);
    link.click();
    link.remove();
  } finally {
    URL.revokeObjectURL(url);
  }
  return recipe;
}
