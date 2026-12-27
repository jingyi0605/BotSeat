import { invoke } from "@tauri-apps/api/core";
import { isTauriDesktop } from "./glass";
import { detectShortcutPlatform } from "./shortcuts";

export type MicrophonePermission = PermissionState | "unknown";

export function usesMacMicrophonePermission(): boolean {
  return isTauriDesktop() && detectShortcutPlatform() === "macos";
}

export function macMicrophonePermission(request: boolean): Promise<MicrophonePermission> {
  return invoke("system_microphone_permission", { request });
}

// ScreenBot records in a separate native webview sharing the desktop origin.
let currentScope: string | undefined;
const activeKey = "botseat:active-microphone-scope";

export function setMicrophoneScope(scope: string, desktop: boolean) {
  currentScope = scope;
  if (desktop) {
    try { localStorage.setItem(activeKey, scope); } catch { /* Storage unavailable. */ }
  }
}

function microphoneKey() {
  const scope = currentScope ?? localStorage.getItem(activeKey);
  return scope ? "botseat:preferred-microphone:" + scope : "botseat:preferred-microphone";
}

export function preferredMicrophone(): string {
  try { return localStorage.getItem(microphoneKey()) ?? ""; } catch { return ""; }
}

export function selectMicrophone(deviceId: string) {
  try { localStorage.setItem(microphoneKey(), deviceId); } catch { /* Storage unavailable. */ }
}
