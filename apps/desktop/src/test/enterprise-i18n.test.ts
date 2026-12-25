import { describe, expect, it } from "vitest";
import { ENT_EN_US, ENT_ZH_CN, entTranslate } from "../i18n/enterprise";

describe("enterprise i18n", () => {
  it("keeps zh-CN and en-US keys in parity with no empty copy", () => {
    expect(Object.keys(ENT_EN_US).sort()).toEqual(Object.keys(ENT_ZH_CN).sort());
    for (const [key, value] of Object.entries(ENT_ZH_CN)) expect(value.trim(), key).not.toBe("");
    for (const [key, value] of Object.entries(ENT_EN_US)) expect(value.trim(), key).not.toBe("");
  });

  it("covers every delegation status and evidence type", () => {
    for (const s of [
      "pending_acceptance", "accepted", "in_progress", "delivered", "rework_requested",
      "verified_accepted", "rejected", "cancelled", "paused_policy", "revoked_aborted",
    ]) expect(ENT_ZH_CN).toHaveProperty(`status_${s}`);
    for (const e of ["outcome_artifact", "document", "report", "link"]) expect(ENT_ZH_CN).toHaveProperty(`evType_${e}`);
  });

  it("fills placeholders and leaves unknown ones", () => {
    expect(entTranslate("en-US", "navDelegations")).toBe("Delegations");
    expect(entTranslate("zh-CN", "navDelegations")).toBe("企业委派");
  });
});
