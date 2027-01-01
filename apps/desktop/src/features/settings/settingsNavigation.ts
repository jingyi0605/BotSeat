import {
  AudioLines,
  BrainCircuit,
  CloudDownload,
  Cpu,
  HardDrive,
  Keyboard,
  Server,
  Settings,
  Target,
  Wrench,
  BarChart3,
} from "lucide-react";
import type { AppMessageKey } from "../../i18n";

export type SettingsTabId =
  | "general"
  | "model"
  | "usage"
  | "voice"
  | "cloud-computers"
  | "keyboard"
  | "server"
  | "goals"
  | "tools"
  | "storage"
  | "updates";

export interface SettingsNavItem {
  id: SettingsTabId;
  labelKey: AppMessageKey;
  icon: typeof Settings;
}

const ALL_NAV_ITEMS: ReadonlyArray<SettingsNavItem> = [
  { id: "general", labelKey: "settingsTabGeneral", icon: Settings },
  { id: "model", labelKey: "settingsTabModel", icon: BrainCircuit },
  { id: "usage", labelKey: "settingsTabUsage", icon: BarChart3 },
  { id: "voice", labelKey: "settingsTabVoice", icon: AudioLines },
  { id: "cloud-computers", labelKey: "settingsTabCloudComputers", icon: Cpu },
  { id: "keyboard", labelKey: "settingsTabKeyboard", icon: Keyboard },
  { id: "server", labelKey: "settingsTabServer", icon: Server },
  { id: "goals", labelKey: "settingsTabGoals", icon: Target },
  { id: "tools", labelKey: "settingsTabToolManagement", icon: Wrench },
  { id: "storage", labelKey: "settingsTabStorage", icon: HardDrive },
  { id: "updates", labelKey: "settingsTabUpdates", icon: CloudDownload },
];

/**
 * Computes visible settings sections according to the Spec 012 space visibility matrix:
 * - Enterprise space NEVER mounts `model`, `cloud-computers`, `server`, or `tools` (shows read-only
 *   `usage` instead of `model`, and keeps `general`, `usage`, `voice`, `keyboard` on desktop,
 *   `goals`, `storage`, `updates`).
 * - Personal space shows `model` (which embeds Personal Token Usage card + details),
 *   `cloud-computers`, `server`, and `tools` (both Tool Providers and Tools & Permissions sub-tabs).
 * - Hosted Web NEVER mounts `keyboard` (desktop host global/in-app shortcuts).
 */
export function getVisibleSettingsTabs(params: {
  isEnterprise: boolean;
  isHostedWeb: boolean;
}): SettingsTabId[] {
  if (params.isEnterprise) {
    const tabs: SettingsTabId[] = ["general", "usage", "voice"];
    if (!params.isHostedWeb) {
      tabs.push("keyboard");
    }
    tabs.push("goals", "storage", "updates");
    return tabs;
  }

  const tabs: SettingsTabId[] = ["general", "model", "voice", "cloud-computers"];
  if (!params.isHostedWeb) {
    tabs.push("keyboard");
  }
  tabs.push("server", "goals", "tools", "storage", "updates");
  return tabs;
}

export function getVisibleSettingsNavItems(params: {
  isEnterprise: boolean;
  isHostedWeb: boolean;
}): SettingsNavItem[] {
  const ids = new Set(getVisibleSettingsTabs(params));
  return ALL_NAV_ITEMS.filter((item) => ids.has(item.id));
}

export function resolveDeepLinkTab(section?: string | null): SettingsTabId {
  switch (section) {
    case "local-services":
    case "remote-access":
    case "server":
      return "server";
    case "storage":
      return "storage";
    case "updates":
      return "updates";
    case "shortcuts":
    case "keyboard":
      return "keyboard";
    case "model":
      return "model";
    case "usage":
      return "usage";
    case "voice":
    case "voice_notes":
      return "voice";
    case "computer":
    case "cloud-computers":
      return "cloud-computers";
    case "goals":
      return "goals";
    case "providers":
    case "tasks":
    case "tools":
      return "tools";
    case "notifications":
    case "general":
    default:
      return "general";
  }
}

export function resolveDeepLinkPanel(
  section?: string | null,
  panel?: string | null,
): string | null {
  if (panel) return panel;
  if (section === "providers") return "providers";
  if (section === "tasks" || section === "tools") return "permissions";
  return null;
}
