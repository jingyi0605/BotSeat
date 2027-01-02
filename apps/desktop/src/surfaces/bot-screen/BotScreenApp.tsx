import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Spinner } from "../../components/ui";
import { VncTakeoverView } from "../../features/screen-voice/VncTakeoverView";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { BotScreenRpcReply, BotScreenWindowState } from "../../lib/host-bridge";
import { detectShortcutPlatform } from "../../lib/shortcuts";
import { applyThemeToDocument, type AccentColor, type AppearanceMode, type Locale } from "../../lib/theme";
import type { ScreenTakeoverInput, ScreenTakeoverResult, ScreenVncTicket } from "../../lib/types";

function normalizeLocale(value: string): Locale {
  return value.startsWith("en") ? "en-US" : "zh-CN";
}

function normalizeAppearance(value: string): AppearanceMode {
  return value === "dark" || value === "light" || value === "system" ? value : "system";
}

function normalizeAccent(value: string): AccentColor {
  return value === "blue" || value === "purple" || value === "green" ? value : "black";
}

async function callBotScreenRpc<T>(
  method: "issueVncTicket" | "setScreenTakeover" | "screenClipboard",
  params: Record<string, unknown>,
): Promise<T> {
  const reply = await invoke<BotScreenRpcReply>("bot_screen_rpc", {
    request: { method, params },
  });
  if (!reply.ok) {
    const err = reply.error;
    if (err && (typeof err.status === "number" || err.code)) {
      throw new BotSeatApiError({
        status: typeof err.status === "number" ? err.status : 500,
        code: err.code ?? "rpc_error",
        message: err.message || "RPC failed",
      });
    }
    throw new Error(err?.message || "RPC failed");
  }
  return reply.data as T;
}

function createStandaloneVncApi(baseUrl: string, supportsClipboard: boolean): WorkspaceApi {
  const proxy: Partial<WorkspaceApi> = {
    getBaseUrl: () => baseUrl,
    issueVncTicket: (_botId, lease) =>
      callBotScreenRpc<ScreenVncTicket>("issueVncTicket", {
        lease: lease ?? null,
      }),
    setScreenTakeover: (_botId, input: ScreenTakeoverInput) =>
      callBotScreenRpc<ScreenTakeoverResult>("setScreenTakeover", {
        input,
      }),
  };

  if (supportsClipboard) {
    proxy.screenClipboard = (_botId, input) =>
      callBotScreenRpc<{ operation: string; text: string; selectionOwnerAlive: boolean }>(
        "screenClipboard",
        {
          input,
        },
      );
  }

  return proxy as WorkspaceApi;
}

export function BotScreenApp() {
  const [state, setState] = useState<BotScreenWindowState | null>(null);

  useEffect(() => {
    let active = true;
    let dispose: (() => void) | null = null;

    document.documentElement.dataset.hostMode = "desktop";
    document.documentElement.dataset.platform = detectShortcutPlatform();

    void (async () => {
      try {
        const unlisten = await listen<BotScreenWindowState>("bot-screen:state", (ev) => {
          if (active && ev.payload) {
            setState(ev.payload);
          }
        });
        if (!active) {
          unlisten();
          return;
        }
        dispose = unlisten;
      } catch {
        // Proceed to initial state fetch even if event subscription fails.
      }
      if (!active) return;
      try {
        const initial = await invoke<BotScreenWindowState | null>("bot_screen_get_state");
        if (active && initial) {
          setState((prev) => prev ?? initial);
        }
      } catch {
        // Initial state unavailable.
      }
    })();

    return () => {
      active = false;
      dispose?.();
    };
  }, []);

  const locale = normalizeLocale(state?.locale ?? "zh-CN");
  const appearance = normalizeAppearance(state?.appearance ?? "system");
  const accent = normalizeAccent(state?.accent ?? "black");

  useEffect(() => {
    const syncTheme = () => {
      applyThemeToDocument({
        appearance,
        accent,
        glassDisabled: true,
        glassBackend: "css-fallback",
        locale,
      });
    };
    syncTheme();
    if (appearance !== "system" || typeof window.matchMedia !== "function") {
      return;
    }
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", syncTheme);
    return () => mq.removeEventListener("change", syncTheme);
  }, [appearance, accent, locale]);

  const proxyApi = useMemo(
    () => (state ? createStandaloneVncApi(state.baseUrl, state.supportsClipboard) : null),
    [state?.baseUrl, state?.supportsClipboard],
  );

  if (!state || !proxyApi) {
    return (
      <div className="bs-vnc-viewer items-center justify-center">
        <Spinner size={20} />
      </div>
    );
  }

  return (
    <VncTakeoverView
      mode="standalone"
      api={proxyApi}
      botId={state.botId}
      botName={state.botName}
      locale={locale}
      enterprisePaused={state.enterprisePaused}
      policyOverride={state.policy}
    />
  );
}
