import { describe, expect, it } from "vitest";
import {
  createEnterpriseClient,
  KnowledgeIntegrityError,
  normalizeChannel,
  normalizeDelegation,
  normalizeDirectoryMember,
  normalizeOriginChain,
} from "../features/enterprise/client";
import { apiError, delegationRow, fakeEnterpriseApi } from "./enterprise-fixtures";

describe("enterprise client normalizers", () => {
  it("reads snake_case delegation rows and the whole origin chain", () => {
    const view = normalizeDelegation(delegationRow());
    expect(view.id).toBe("d-1");
    expect(view.direction).toBe("inbound");
    expect(view.title).toBe("Prepare report");
    expect(view.instructions).toBe("Summarize Q3");
    expect(view.riskLevel).toBe("low");
    expect(view.acceptanceLockVersion).toBe(1);
    expect(view.originChain).toMatchObject({
      originInitiatorUserId: "alice",
      hopCount: 0,
      visitedUserIds: ["alice"],
      scope: { allowedResources: ["doc:*"], maxForwardDepth: 2 },
    });
  });

  it("reads outbound payload fields and delivery summaries", () => {
    const view = normalizeDelegation(
      delegationRow({
        direction: "outbound",
        status: "delivered",
        payload: {
          title: "T",
          instructions: "I",
          riskLevel: "medium",
          delivery: { summaryText: "done", needsVerification: true, uncoveredGaps: ["gap"] },
        },
      }),
    );
    expect(view.direction).toBe("outbound");
    expect(view.delivery).toMatchObject({ summaryText: "done", needsVerification: true, gaps: ["gap"] });
  });

  it("tolerates an empty origin chain from inbound events", () => {
    expect(normalizeOriginChain({})).toBeNull();
    expect(normalizeDelegation(delegationRow({ origin_scope_ceiling: {} })).originChain).toBeNull();
  });

  it("never lets guests be delegatable, even when Hub says so", () => {
    const guest = normalizeDirectoryMember({ userId: "g", memberType: "guest", delegatable: true });
    expect(guest.delegatable).toBe(false);
    expect(normalizeDirectoryMember({ userId: "m", memberType: "member" }).delegatable).toBe(true);
  });

  it("marks revoked or read-only channels as not postable", () => {
    expect(normalizeChannel({ hub_channel_id: "c1", name: "ops", permissions: { revoked: true } }).canPost).toBe(false);
    expect(normalizeChannel({ hub_channel_id: "c1", member_role: "viewer" }).canPost).toBe(false);
    expect(normalizeChannel({ hub_channel_id: "c1", name: "ops" })).toMatchObject({ name: "ops", canPost: true });
  });
});

describe("enterprise client requests", () => {
  it("returns null when the api has no generic request helpers (demo mode)", () => {
    expect(createEnterpriseClient({} as never)).toBeNull();
    expect(createEnterpriseClient(null)).toBeNull();
  });

  it("always forces auto-accept rules to low risk", async () => {
    const { api, find } = fakeEnterpriseApi({
      "POST /api/enterprise/collab/auto-accept-rules": { rule: { id: "r1", name: "n", enabled: true } },
    });
    const client = createEnterpriseClient(api)!;
    await client.saveRule({
      name: "n",
      allowedSenderUserIds: ["alice"],
      allowedProjectIds: [],
      enabled: true,
    } as never);
    expect((find("POST", "/api/enterprise/collab/auto-accept-rules")[0].body as { maxRiskLevel: string }).maxRiskLevel).toBe("low");
  });

  it("sends the acceptance lock version it was given", async () => {
    const { api, find } = fakeEnterpriseApi({
      "POST /api/enterprise/collab/delegations/d-1/acceptance": { delegation: delegationRow({ status: "verified_accepted" }) },
    });
    const view = await createEnterpriseClient(api)!.decideAcceptance("d-1", "accept", 4);
    expect(view.status).toBe("verified_accepted");
    expect(find("POST", "/api/enterprise/collab/delegations/d-1/acceptance")[0].body).toEqual({
      decision: "accept",
      expectedAcceptanceLockVersion: 4,
    });
  });

  it("surfaces BotSeatApiError codes untouched", async () => {
    const { api } = fakeEnterpriseApi({
      "POST /api/enterprise/collab/delegations/d-1/progress": () => {
        throw apiError(400, "outbound_privacy_violation");
      },
    });
    await expect(createEnterpriseClient(api)!.reportProgress("d-1", { summaryText: "x" } as never)).rejects.toMatchObject({
      code: "outbound_privacy_violation",
    });
  });

  it("refuses knowledge bytes whose SHA-256 disagrees with the server header", async () => {
    const bytes = new TextEncoder().encode("hello");
    const good = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
    const respond = (sha: string) =>
      new Response(bytes, { headers: { "x-botseat-content-sha256": sha, "content-type": "text/plain" } });
    const ok = fakeEnterpriseApi({ "GET /api/enterprise/templates/knowledge-files/f1/download": () => respond(good) });
    const download = await createEnterpriseClient(ok.api)!.downloadKnowledgeFile("f1");
    expect(download.sha256).toBe(good);
    const bad = fakeEnterpriseApi({ "GET /api/enterprise/templates/knowledge-files/f1/download": () => respond("00".repeat(32)) });
    await expect(createEnterpriseClient(bad.api)!.downloadKnowledgeFile("f1")).rejects.toBeInstanceOf(KnowledgeIntegrityError);
    const none = fakeEnterpriseApi({ "GET /api/enterprise/templates/knowledge-files/f1/download": () => new Response(bytes) });
    await expect(createEnterpriseClient(none.api)!.downloadKnowledgeFile("f1")).rejects.toBeInstanceOf(KnowledgeIntegrityError);
  });
});
