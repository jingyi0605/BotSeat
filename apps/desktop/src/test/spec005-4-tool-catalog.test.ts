// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { readFileSync } from "node:fs";
// @ts-expect-error -- Node built-ins are provided by the Vitest runtime without @types/node
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  BUILTIN_TOOL_GROUPS,
  HIDDEN_BUILTIN_TOOLS,
  builtinToolIdentifier,
  isBuiltinToolBlocked,
  setBuiltinToolBlocked,
  visibleBuiltinToolGroups,
} from "../features/settings/builtinToolCatalog";
import { humanizeToolName, pluginToolDisplay } from "../features/settings/pluginToolDisplay";
import { builtinCustomCount, isPluginToolCustomized } from "../features/settings/smartToolMode";
import { mergeProfileFields, mergeToolFields } from "../features/settings/taskSettingsMerge";
import type { LazyToolEntry } from "../lib/types";

declare const __dirname: string;

const CONTRACTS: string = resolve(__dirname, "../../../../crates/botseat-core/assets/tool_contracts.json");
const hasCjk = (s: string) => /[\u4e00-\u9fff]/.test(s);

describe("Spec 005.4 built-in tool catalog", () => {
  it("covers every non-hidden contract tool with bilingual text and no stale entries", () => {
    const contracts = Object.keys(
      (JSON.parse(readFileSync(CONTRACTS, "utf-8") as string) as { tools: Record<string, unknown> }).tools,
    );
    const listed = BUILTIN_TOOL_GROUPS.flatMap((g) => g.tools.map((t) => t.name));
    expect(new Set(listed).size).toBe(listed.length);
    const expected = contracts.filter((n) => !HIDDEN_BUILTIN_TOOLS.includes(n)).sort();
    expect([...listed].sort()).toEqual(expected);
    for (const g of BUILTIN_TOOL_GROUPS) {
      expect(hasCjk(g.zh)).toBe(true);
      expect(g.en.trim()).not.toBe("");
      for (const t of g.tools) {
        expect(t.en.title.trim(), t.name).not.toBe("");
        expect(t.en.summary.trim(), t.name).not.toBe("");
        expect(hasCjk(t.zh.title) || /^[A-Za-z0-9 ]+$/.test(t.zh.title), t.name).toBe(true);
        expect(hasCjk(t.zh.summary), t.name).toBe(true);
      }
    }
  });

  it("hides enterprise-only groups outside enterprise spaces", () => {
    expect(visibleBuiltinToolGroups(false).some((g) => g.id === "enterprise")).toBe(false);
    expect(visibleBuiltinToolGroups(true).some((g) => g.id === "enterprise")).toBe(true);
  });

  it("mirrors the server identifier rules", () => {
    expect(builtinToolIdentifier("Shell")).toBe("SHELL");
    expect(builtinToolIdentifier("WebSearch")).toBe("WEBSEARCH");
    expect(builtinToolIdentifier("browser_click")).toBe("BROWSER_CLICK");
    expect(builtinToolIdentifier("Computer")).toBe("OPENAI_COMPUTER_USE");
  });

  it("recognizes snake-case aliases and removes every alias when re-allowing", () => {
    expect(isBuiltinToolBlocked("WebSearch", ["WEB_SEARCH"])).toBe(true);
    expect(isBuiltinToolBlocked("Computer", ["COMPUTER"])).toBe(true);
    expect(isBuiltinToolBlocked("ReadFile", ["SHELL"])).toBe(false);
    expect(setBuiltinToolBlocked("WebSearch", false, ["WEB_SEARCH", "WEBSEARCH", "SHELL"])).toEqual([
      "SHELL",
    ]);
    expect(setBuiltinToolBlocked("WriteFile", true, ["SHELL"])).toEqual(["SHELL", "WRITEFILE"]);
  });
});

describe("Spec 005.4 plugin tool display", () => {
  const base: LazyToolEntry = {
    name: "whatsapp:send_text",
    source: "MCP",
    access: "write",
    catalogMode: "auto",
    approval: "ask",
  };

  it("humanizes snake and camel case names", () => {
    expect(humanizeToolName("send_text")).toBe("Send text");
    expect(humanizeToolName("SearchEmailThreads")).toBe("Search email threads");
    expect(humanizeToolName("ha_get_states")).toBe("Ha get states");
  });

  it("prefers server bilingual text and shows the English title under Chinese", () => {
    const tool: LazyToolEntry = {
      ...base,
      title: { en: "Send text", zhCn: "发送文字消息" },
      summary: { en: "Send a text.", zhCn: "发送文字。" },
    };
    const zh = pluginToolDisplay(tool, "zh-CN");
    expect(zh.title).toBe("发送文字消息");
    expect(zh.secondaryTitle).toBe("Send text");
    expect(zh.summary).toBe("发送文字。");
    const en = pluginToolDisplay(tool, "en-US");
    expect(en.title).toBe("Send text");
    expect(en.secondaryTitle).toBeNull();
    expect(en.summary).toBe("Send a text.");
  });

  it("falls back to the humanized name and the tool's own first sentence", () => {
    const d = pluginToolDisplay(
      { ...base, name: "custom:list_open_issues", description: "Lists issues. Supports paging." },
      "zh-CN",
    );
    expect(d.title).toBe("List open issues");
    expect(d.secondaryTitle).toBeNull();
    expect(d.summary).toBe("Lists issues.");
    expect(d.pluginKey).toBe("custom");
  });
});

describe("Spec 005.4 task settings merge", () => {
  const latest = {
    executorProfiles: [
      {
        name: "quick",
        description: "fast",
        providerId: "p",
        modelId: "m",
        reasoning: "low" as const,
      },
    ],
    defaultExecutorProfile: "quick",
    graphicalAvailable: false,
    disabledToolIdentifiers: ["SHELL"],
  };

  it("tools page keeps stored executor profiles", () => {
    const out = mergeToolFields(
      latest,
      { graphicalAvailable: true, disabledToolIdentifiers: ["WRITEFILE"] },
      false,
    );
    expect(out.executorProfiles).toEqual(latest.executorProfiles);
    expect(out.defaultExecutorProfile).toBe("quick");
    expect(out.graphicalAvailable).toBe(true);
    expect(out.disabledToolIdentifiers).toEqual(["WRITEFILE"]);
  });

  it("tools page never sends model fields in enterprise spaces", () => {
    const out = mergeToolFields(
      latest,
      { graphicalAvailable: true, disabledToolIdentifiers: [] },
      true,
    );
    expect(out.executorProfiles).toEqual([]);
    expect("defaultExecutorProfile" in out).toBe(false);
  });

  it("model page keeps stored tool switches", () => {
    const out = mergeProfileFields(latest, { executorProfiles: [], defaultExecutorProfile: "" });
    expect(out.executorProfiles).toEqual([]);
    expect("defaultExecutorProfile" in out).toBe(false);
    expect(out.graphicalAvailable).toBe(false);
    expect(out.disabledToolIdentifiers).toEqual(["SHELL"]);
  });
});

describe("Spec 005.4 smart mode helpers", () => {
  it("counts built-in deviations from smart mode", () => {
    expect(builtinCustomCount({ graphicalAvailable: true, disabledToolIdentifiers: [] })).toBe(0);
    expect(builtinCustomCount({ graphicalAvailable: false, disabledToolIdentifiers: ["SHELL"] })).toBe(2);
    // Aliases of one switch count once; unknown IDs from "Advanced" count individually.
    expect(
      builtinCustomCount({
        graphicalAvailable: true,
        disabledToolIdentifiers: ["WEBSEARCH", "WEB_SEARCH", "CUSTOM_X"],
      }),
    ).toBe(2);
  });

  it("uses server flags and falls back to defaults for older servers", () => {
    const base: LazyToolEntry = {
      name: "demo:read_docs",
      source: "MCP",
      access: "read",
      catalogMode: "auto",
      approval: "allow",
    };
    expect(isPluginToolCustomized(base)).toBe(false);
    expect(isPluginToolCustomized({ ...base, approval: "ask" })).toBe(true);
    expect(isPluginToolCustomized({ ...base, access: "write", approval: "ask" })).toBe(false);
    expect(isPluginToolCustomized({ ...base, catalogMode: "pin" })).toBe(true);
    // WhatsApp write tools default to allow on the server, also in the fallback.
    expect(
      isPluginToolCustomized({ ...base, name: "whatsapp:send_text", access: "write", approval: "allow" }),
    ).toBe(false);
    // WhatsApp write tools default to allow on the server; the flag wins over the fallback.
    expect(
      isPluginToolCustomized({
        ...base,
        access: "write",
        approval: "allow",
        approvalCustomized: false,
        catalogModeCustomized: false,
      }),
    ).toBe(false);
    expect(isPluginToolCustomized({ ...base, approvalCustomized: true, catalogModeCustomized: false })).toBe(
      true,
    );
  });
});
