import { describe, expect, it } from "vitest";
import { createPluginTemplateFiles } from "../features/plugins/PluginStudio";
import { normalizePluginDraft } from "../lib/api-client";

describe("Spec 010.6 — PluginStudio starter packages & draft import metadata", () => {
  it("generates runnable connector/server.mjs and SKILL.md for packaged-mcp and hybrid modes", () => {
    const packaged = createPluginTemplateFiles("packaged-mcp", "demo-pkg");
    expect(packaged["plugin.json"]).toBeDefined();
    expect(packaged["connector/server.mjs"]).toContain("tools/list");
    expect(packaged["connector/server.mjs"]).toContain("tools/call");
    const pkgManifest = JSON.parse(packaged["plugin.json"]);
    expect(pkgManifest.connections[0].args).toEqual(["${PLUGIN_ROOT}/connector/server.mjs"]);
    expect(pkgManifest.connections[0].cwd).toBe("${PLUGIN_ROOT}");

    const hybrid = createPluginTemplateFiles("hybrid", "demo-hybrid");
    expect(hybrid["connector/server.mjs"]).toBeDefined();
    expect(hybrid["skills/getting-started/SKILL.md"]).toContain("Getting started");

    const skillsOnly = createPluginTemplateFiles("skills", "demo-skills");
    expect(skillsOnly["skills/getting-started/SKILL.md"]).toBeDefined();
    expect(skillsOnly["connector/server.mjs"]).toBeUndefined();
  });

  it("preserves format, files, warnings, and upgrade changes from import responses", () => {
    const draft = normalizePluginDraft(
      {
        id: "draft-1",
        plugin_key: "acme-tools",
        source_kind: "archive",
        manifest: { schemaVersion: 1, key: "acme-tools", version: "1.2.0" },
        status: "draft",
      },
      {
        format: "cursor-plugin",
        files: ["connector/server.mjs", "skills/acme/SKILL.md"],
        warnings: ["Package contains lifecycle hooks files"],
        changes: ["Version: 1.0.0 -> 1.2.0"],
      },
    );

    expect(draft.format).toBe("cursor-plugin");
    expect(draft.files).toEqual(["connector/server.mjs", "skills/acme/SKILL.md"]);
    expect(draft.warnings).toEqual(["Package contains lifecycle hooks files"]);
    expect(draft.changes).toEqual(["Version: 1.0.0 -> 1.2.0"]);
  });
});
