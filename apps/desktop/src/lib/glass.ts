import { invoke } from "@tauri-apps/api/core";
import type { AppearanceMode, GlassBackend } from "./theme";

export type PlatformKind = "macos" | "windows" | "linux" | "web";
export type NativeGlassRegionId =
  | "sidebar"
  | "inspector"
  | "titlebar"
  | "window_frame"
  | "overlay_root";
export type GlassVariant = "regular" | "clear";

export interface GlassCapabilities {
  backend: GlassBackend;
  platform: PlatformKind;
  osMajorVersion: number;
  reduceTransparency: boolean;
  nativeGlassDisabled: boolean;
  supportsLiquidGlass: boolean;
}

export interface GlassRegionSpec {
  id: NativeGlassRegionId;
  x: number;
  y: number;
  width: number;
  height: number;
  cornerRadius?: number;
  variant?: GlassVariant;
  visible?: boolean;
}

const WEB_FALLBACK_CAPABILITIES: GlassCapabilities = {
  backend: "css-fallback",
  platform: "web",
  osMajorVersion: 0,
  reduceTransparency: false,
  nativeGlassDisabled: false,
  supportsLiquidGlass: false,
};

/** Returns true only when running inside the Tauri v2 desktop host WebView. */
export function isTauriDesktop(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function isHostedWebMode(): boolean {
  return !isTauriDesktop();
}

export async function getGlassCapabilities(): Promise<GlassCapabilities> {
  if (!isTauriDesktop()) {
    return WEB_FALLBACK_CAPABILITIES;
  }
  return invoke<GlassCapabilities>("glass_get_capabilities");
}

export async function setNativeGlassEnabled(enabled: boolean): Promise<GlassCapabilities> {
  if (!isTauriDesktop()) {
    return {
      ...WEB_FALLBACK_CAPABILITIES,
      nativeGlassDisabled: !enabled,
    };
  }
  return invoke<GlassCapabilities>("glass_set_enabled", { enabled });
}

export async function syncGlassRegions(regions: GlassRegionSpec[]): Promise<void> {
  if (!isTauriDesktop()) {
    return;
  }
  await invoke<void>("glass_sync_regions", { regions });
}

export async function setNativeTheme(theme: AppearanceMode): Promise<void> {
  if (!isTauriDesktop()) {
    return;
  }
  await invoke<void>("glass_set_theme", { theme });
}

/**
 * Synchronizes host-reported platform and glass capability flags onto `<html>`
 * dataset attributes (Spec 012 docs/ipc-and-ui-contracts.md §2.2).
 */
export function applyGlassCapabilitiesToDocument(caps: GlassCapabilities): void {
  if (typeof document === "undefined") {
    return;
  }
  const root = document.documentElement;
  root.dataset.hostMode = isTauriDesktop() ? "desktop" : "web";
  root.dataset.platform = caps.platform;
  root.dataset.glassBackend = caps.backend;
  root.dataset.glassDisabled = caps.nativeGlassDisabled || caps.reduceTransparency ? "true" : "false";
}
