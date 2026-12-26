import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TooltipProvider } from "../components/ui";
import { HttpWorkspaceApi } from "../lib/api-client";
import { DemoWorkspaceApi } from "../lib/demo-adapter";
import { DEFAULT_HOST_PREFS, formatDesktopError, type HostBridge } from "../lib/host-bridge";
import type { DurableSendJournal } from "../lib/types";
import { DurableSendScheduler } from "../stores/durable-send";
import { BotDockApp } from "../surfaces/botdock/BotDockApp";
import { ScreenBotOverlay } from "../surfaces/screenbot/ScreenBotOverlay";

const ALL_SURFACE_SOURCES = import.meta.glob<string>("../surfaces/**/*.{ts,tsx}", {
  query: "?raw",
  import: "default",
  eager: true,
});

function createMinimalBridge(): {
  bridge: HostBridge;
  staged: Map<string, Uint8Array>;
} {
  const journals = new Map<string, DurableSendJournal>();
  const staged = new Map<string, Uint8Array>();
  const key = (s: string, id: string) => `${s}::${id}`;
  return {
    staged,
    bridge: {
      isDesktop: true,
      isHostedWeb: false,
      async readAuthToken() {
        return null;
      },
      async writeAuthToken() {},
      async clearAuthToken() {},
      readLastProfile: () => null,
      writeLastProfile: () => {},
      async readPrefs() {
        return DEFAULT_HOST_PREFS;
      },
      async writePrefs(patch) {
        return { ...DEFAULT_HOST_PREFS, ...patch };
      },
      async getGlassCapabilities() {
        return {
          backend: "liquid-glass",
          platform: "macos",
          osMajorVersion: 27,
          reduceTransparency: false,
          nativeGlassDisabled: false,
          supportsLiquidGlass: true,
        };
      },
      async setNativeGlassEnabled(enabled) {
        return {
          backend: enabled ? "liquid-glass" : "css-fallback",
          platform: "macos",
          osMajorVersion: 27,
          reduceTransparency: false,
          nativeGlassDisabled: !enabled,
          supportsLiquidGlass: true,
        };
      },
      async setNativeTheme() {},
      applyGlassCapabilities() {},
      subscribeCrossTabSignOut: () => () => {},
      async getShortcuts() {
        return { bindings: {}, screenbotShortcut: "DoubleCommand", recording: false };
      },
      async setShortcut() {
        return { bindings: {}, screenbotShortcut: "DoubleCommand", recording: false };
      },
      async setShortcutRecording(recording) {
        return { bindings: {}, screenbotShortcut: "DoubleCommand", recording };
      },
      async showNotification() {
        return { shown: true, suppressedReason: null };
      },
      subscribeNotificationClick: () => () => {},
      async durableSendRead(scope) {
        return journals.get(scope) ?? null;
      },
      async durableSendWrite(scope, journal) {
        journals.set(scope, structuredClone(journal));
        return 1;
      },
      async durableSendStageFile(scope, stagingId, bytes) {
        staged.set(key(scope, stagingId), new Uint8Array(bytes));
        return { stagingId, byteSize: bytes.byteLength };
      },
      async durableSendReadStaged(scope, stagingId) {
        const found = staged.get(key(scope, stagingId));
        if (!found) throw new Error("Missing staged file");
        return new Uint8Array(found);
      },
      async durableSendDiscardStaged(scope, stagingId) {
        staged.delete(key(scope, stagingId));
      },
      async durableSendPruneOrphans() {
        return 0;
      },
    },
  };
}

describe("Spec 012 Phase 4 — ScreenBot & BotDock Native Collaboration Surfaces (FP-086, FP-087)", () => {
  it("renders ScreenBot overlay with recapture draft preservation, Bot switching, Cmd+Enter send and Esc close", async () => {
    const onSend = vi.fn();
    const onClose = vi.fn();
    const onRecapture = vi.fn();

    render(
      <TooltipProvider>
        <ScreenBotOverlay
          initialShot={{
            shotId: "shot-42",
            accountEpoch: 3,
            previewDataUrl: "data:image/jpeg;base64,/9j/4AAQ",
            width: 2560,
            height: 1600,
            draft: "Explain this error stack",
            selectedBotId: "bot-atlas",
            locale: "en-US",
            appearance: "light",
            bots: [
              { id: "bot-atlas", name: "Atlas", isPrimary: true },
              { id: "bot-lex", name: "Lex" },
            ],
          }}
          onSend={onSend}
          onClose={onClose}
          onRecapture={onRecapture}
        />
      </TooltipProvider>,
    );

    expect(screen.getByTestId("screenbot-overlay")).toBeInTheDocument();
    expect(screen.getByDisplayValue("Explain this error stack")).toBeInTheDocument();

    // Switch target Bot to Lex via compact BotPicker menu and send via Cmd+Enter
    fireEvent.click(screen.getByRole("button", { name: "Send to Atlas. Change Bot" }));
    fireEvent.click(screen.getByRole("option", { name: /Lex/ }));
    fireEvent.keyDown(screen.getByDisplayValue("Explain this error stack"), {
      key: "Enter",
      metaKey: true,
    });
    await waitFor(() =>
      expect(onSend).toHaveBeenCalledWith({
        shotId: "shot-42",
        botId: "bot-lex",
        content: "Explain this error stack",
      }),
    );

    // Trigger recapture & Esc close
    fireEvent.click(screen.getByRole("button", { name: "Recapture" }));
    expect(onRecapture).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(screen.getByDisplayValue("Explain this error stack"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledWith("shot-42");
  });

  it("renders all three BotDock surfaces (capsule with red/yellow/blue badges + snooze menu, invitation, composer)", async () => {
    const onContextAction = vi.fn();
    const onSend = vi.fn();
    const onOpenBot = vi.fn();
    const onOpenGoals = vi.fn();

    const baseState = {
      accountScope: "enterprise|https://hub.xinghe.demo|ent-1|u1",
      locale: "en-US" as const,
      appearance: "light",
      bots: [{ id: "bot-atlas", name: "Atlas", messages: 3, goals: 1, running: true }],
      roster: [
        { id: "bot-atlas", name: "Atlas", isPrimary: true },
        { id: "bot-ledger", name: "Ledger" },
      ],
      outcomes: { action: 2, review: 1 },
      anyRunning: true,
    };

    // 1. Compact capsule + right-click timed snooze
    const { rerender } = render(
      <TooltipProvider>
        <BotDockApp
          surface="dock"
          initialState={baseState}
          onOpenBot={onOpenBot}
          onOpenGoals={onOpenGoals}
          onContextAction={onContextAction}
        />
      </TooltipProvider>,
    );

    const capsule = screen.getByTestId("botdock-capsule-surface");
    expect(capsule).toBeInTheDocument();
    // One goals entry carries the yellow (decide / act) and blue (review) badges and routes to Outcomes
    const goals = screen.getByRole("button", {
      name: "Goals, Pending decisions: 2, Pending review: 1",
    });
    expect(goals).toHaveTextContent("2");
    expect(goals).toHaveTextContent("1");
    fireEvent.click(goals);
    expect(onOpenGoals).toHaveBeenCalledTimes(1);
    // The Bot avatar carries its unread badge; the planet button opens the composer
    expect(
      screen.getByRole("button", { name: "Atlas, Unread messages: 3, Goals: 1" }),
    ).toHaveTextContent("3");
    fireEvent.click(
      screen.getByRole("button", {
        name: "Click to open quick composer, Bot activity in progress",
      }),
    );
    expect(onOpenBot).toHaveBeenCalledWith(null);

    fireEvent.contextMenu(capsule);
    expect(screen.getByTestId("botdock-context-menu")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Hide until tomorrow" }));
    expect(onContextAction).toHaveBeenCalledWith("snooze", "today");

    // 2. Drop invitation surface
    rerender(
      <TooltipProvider>
        <BotDockApp surface="invitation" initialState={baseState} />
      </TooltipProvider>,
    );
    expect(screen.getByTestId("botdock-invitation-surface")).toBeInTheDocument();
    expect(screen.getByText(/Drop files to send to a Bot/)).toBeInTheDocument();

    // 3. Quick composer surface supporting Chat & Outcome mode with dropped files
    rerender(
      <TooltipProvider>
        <BotDockApp
          surface="composer"
          initialState={baseState}
          initialDroppedFiles={[
            {
              id: "drop-1",
              fileName: "receipt.png",
              mimeType: "image/png",
              byteSize: 2048,
            },
          ]}
          onSend={onSend}
        />
      </TooltipProvider>,
    );
    expect(screen.getByTestId("botdock-composer-surface")).toBeInTheDocument();
    expect(screen.getByText("receipt.png")).toBeInTheDocument();

    // Tab (or the mode pill) switches chat -> goal mode; the placeholder follows
    const input = screen.getByPlaceholderText(/Add instructions or context/);
    fireEvent.keyDown(input, { key: "Tab" });
    expect(screen.getByRole("button", { name: "Note mode" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.change(screen.getByPlaceholderText(/Note mode/), {
      target: { value: "Verify Q4 receipt" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Send message" }));

    await waitFor(() =>
      expect(onSend).toHaveBeenCalledWith(
        expect.objectContaining({
          botId: "bot-atlas",
          mode: "outcome",
          content: "Verify Q4 receipt",
          droppedIds: ["drop-1"],
        }),
      ),
    );
  });

  it("routes pre-staged ScreenBot/BotDock attachments through DurableSendScheduler without re-staging", async () => {
    const { bridge, staged } = createMinimalBridge();
    const api = new DemoWorkspaceApi("enterprise");
    const scope = "enterprise|https://hub.xinghe.demo|ent-1|u1";
    const stagingId = "550e8400-e29b-41d4-a716-446655440077";
    staged.set(`${scope}::${stagingId}`, new Uint8Array([0x89, 80, 78, 71]));

    const delivered: string[] = [];
    const scheduler = new DurableSendScheduler({
      scope,
      api,
      bridge,
      onDelivered: (msg) => delivered.push(msg.id),
    });

    await scheduler.enqueueStaged({
      channelId: "chan-atlas",
      content: "ScreenBot question",
      nonce: "screenbot-shot-77",
      stagedAttachments: [
        {
          stagingId,
          name: "screenbot-capture.png",
          mimeType: "image/png",
          byteSize: 4,
        },
      ],
    });
    await scheduler.flush();

    expect(delivered).toHaveLength(1);
    expect(staged.size).toBe(0);
    const detail = await api.getChannelDetail("chan-atlas");
    const sent = detail.messages.find((m) => m.nonce === "screenbot-shot-77");
    expect(sent?.attachments?.[0]?.name).toBe("screenbot-capture.png");
    scheduler.dispose();
  });

  it("uploads multipart audio with real extension to /api/v0/transcriptions, sends OutcomeIntakeRequest fields, and formats DesktopError cleanly", async () => {
    const calls: Array<{ url: string; init?: RequestInit }> = [];
    const mockFetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      calls.push({ url, init });
      if (url.endsWith("/api/v0/outcomes/intake")) {
        return new Response(JSON.stringify({ id: "out-1", title: "Deliver Q4", stage: "intake" }), {
          status: 201,
          headers: { "Content-Type": "application/json" },
        });
      }
      return new Response(JSON.stringify({ text: "Summarize Q4 metrics" }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });
    const httpApi = new HttpWorkspaceApi({
      baseUrl: "http://127.0.0.1:8787",
      getToken: () => "tok-stt",
      fetchImpl: mockFetch as unknown as typeof fetch,
    });
    const res = await httpApi.transcribeAudio(new Uint8Array(64), "audio/mp4");
    expect(res.text).toBe("Summarize Q4 metrics");
    const headers = calls[0].init?.headers as Record<string, string>;
    expect(calls[0].url).toBe("http://127.0.0.1:8787/api/v0/transcriptions");
    expect(headers.Authorization).toBe("Bearer tok-stt");
    expect(calls[0].init?.body).toBeInstanceOf(FormData);
    const uploadedFile = (calls[0].init?.body as FormData).get("file") as File;
    expect(uploadedFile.name).toBe("voice.m4a");

    // Verify OutcomeIntakeRequest aligns with crates/botseat-server/src/outcome/routes.rs
    const botUuid = "550e8400-e29b-41d4-a716-446655440000";
    await httpApi.createOutcomeIntake(
      "Deliver Q4",
      "Atlas",
      [{ sha256: "a".repeat(64), fileName: "spec.pdf", mimeType: "application/pdf", byteSize: 12 }],
      { botId: botUuid, clientRequestId: "botdock-req-1" },
    );
    const intakeBody = JSON.parse(String(calls[1].init?.body));
    expect(intakeBody.text).toBe("Deliver Q4");
    expect(intakeBody.botId).toBe(botUuid);
    expect(intakeBody.clientRequestId).toBe("botdock-req-1");
    expect(intakeBody.attachments).toHaveLength(1);

    // Structured Tauri DesktopError never formats as "[object Object]"
    expect(
      formatDesktopError(
        { code: "SCREEN_PERMISSION_DENIED", message: "Permission required" },
        "Fallback",
      ),
    ).toBe("Permission required");
    expect(formatDesktopError({}, "Fallback")).toBe("Fallback");
  });

  it("enforces strict credential isolation and zero hardcoded CJK in overlay surfaces", () => {
    const stripComments = (src: string) =>
      src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
    const cjkRegex = /[\u4e00-\u9fff]/;
    const forbiddenCreds =
      /(auth_store|readAuthToken|writeAuthToken|keyring|localStorage.*token|stores\/auth)/i;

    const files = Object.entries(ALL_SURFACE_SOURCES);
    expect(files.length).toBeGreaterThanOrEqual(4);
    for (const [filePath, source] of files) {
      const code = stripComments(source);
      expect(cjkRegex.test(code), `${filePath} must not contain hardcoded CJK`).toBe(false);
      expect(
        forbiddenCreds.test(code),
        `${filePath} overlay must remain 100% credential-free`,
      ).toBe(false);
    }
  });
});
