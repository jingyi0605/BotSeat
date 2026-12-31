import { describe, expect, it } from "vitest";
import {
  CLIENT_CAPABILITIES_HEADER,
  DESKTOP_CLIENT_CAPABILITIES,
  HttpWorkspaceApi,
} from "../lib/api-client";

describe("enterprise client capabilities", () => {
  it("declares the Hub mandatory capabilities on login and business requests", async () => {
    const seen: Array<{ path: string; caps: string | undefined }> = [];
    const fetchImpl = (async (url: string, init?: RequestInit) => {
      const headers = (init?.headers ?? {}) as Record<string, string>;
      seen.push({ path: url.replace("https://hub.invalid", ""), caps: headers[CLIENT_CAPABILITIES_HEADER] });
      return Response.json({ token: "t", user: { id: "u1", username: "jackson" } });
    }) as typeof fetch;
    const api = new HttpWorkspaceApi({ baseUrl: "https://hub.invalid", getToken: () => "t", fetchImpl });

    await api.login("jackson", "secret");
    await api.requestJson("/api/v0/profile");

    expect(seen.map((s) => s.path)).toEqual(["/api/auth/login", "/api/v0/profile"]);
    for (const { caps } of seen) {
      expect(caps?.split(",").sort()).toEqual(
        [
          "bot_ownership_guard_v1",
          "enterprise_disconnect_fail_closed_v1",
          "hide_model_settings_v1",
          "parallelTasksV1",
          "space_isolation_v1",
        ],
      );
    }
    expect(DESKTOP_CLIENT_CAPABILITIES).toHaveLength(5);
  });
});
