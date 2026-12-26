import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { readAppearance, saveAppearance } from "../lib/account-preferences";
import { readPersonalSpaceName, writePersonalSpaceName } from "../lib/space-names";

describe("account preferences", () => {
  beforeEach(() => {
    const data = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (k: string) => data.get(k) ?? null,
      setItem: (k: string, v: string) => data.set(k, v),
    });
  });
  afterEach(() => vi.unstubAllGlobals());

  it("restores device settings and cached names only for their account", () => {
    const home = "https://home.test";
    const local = { theme: "dark", locale: "en-US", disableNativeGlass: true } as const;
    saveAppearance("alice", local);
    expect(readAppearance("alice")).toEqual(local);
    expect(readAppearance("bob")).toEqual({ theme: "system", locale: "zh-CN", disableNativeGlass: false });
    writePersonalSpaceName(home, "House", "alice");
    expect(readPersonalSpaceName(home, "alice")).toBe("House");
    expect(readPersonalSpaceName(home, "bob")).toBe("");
  });
});
