import {
  AudioLines,
  BrainCircuit,
  CloudDownload,
  Cpu,
  Globe,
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
  | "keyboard"
  | "model"
  | "usage"
  | "voice"
  | "cloud-computers"
  | "goals"
  | "server"
  | "storage"
  | "providers"
  | "tools"
  | "updates";

export interface SettingsNavItem {
  id: SettingsTabId;
  labelKey: AppMessageKey;
  icon: typeof Settings;
}

const ALL_NAV_ITEMS: ReadonlyArray<SettingsNavItem> = [
  { id: "general", labelKey: "settingsTabGeneral", icon: Settings },
  { id: "keyboard", labelKey: "settingsTabKeyboard", icon: Keyboard },
  { id: "model", labelKey: "settingsTabModel", icon: BrainCircuit },
  { id: "usage", labelKey: "settingsTabUsage", icon: BarChart3 },
  { id: "voice", labelKey: "settingsTabVoice", icon: AudioLines },
  { id: "cloud-computers", labelKey: "settingsTabCloudComputers", icon: Cpu },
  { id: "goals", labelKey: "settingsTabGoals", icon: Target },
  { id: "server", labelKey: "settingsTabServer", icon: Server },
  { id: "storage", labelKey: "settingsTabStorage", icon: HardDrive },
  { id: "providers", labelKey: "settingsTabProviders", icon: Globe },
  { id: "tools", labelKey: "settingsTabTools", icon: Wrench },
  { id: "updates", labelKey: "settingsTabUpdates", icon: CloudDownload },
];

/**
 * Computes visible settings sections according to the Spec 012 space visibility matrix:
 * - Enterprise space NEVER mounts `model` or `providers` (shows read-only `usage` instead of `model`).
 * - Personal space shows `model` (which embeds Personal Token Usage card + details) and `providers`.
 * - Hosted Web NEVER mounts `keyboard` (desktop host global/in-app shortcuts).
 */
export function getVisibleSettingsTabs(params: {
  isEnterprise: boolean;
  isHostedWeb: boolean;
}): SettingsTabId[] {
  const tabs: SettingsTabId[] = ["general"];
  if (!params.isHostedWeb) {
    tabs.push("keyboard");
  }
  if (params.isEnterprise) {
    tabs.push("usage");
  } else {
    tabs.push("model");
  }
  tabs.push("voice", "cloud-computers", "goals", "server", "storage");
  if (!params.isEnterprise) {
    tabs.push("providers");
  }
  tabs.push("tools", "updates");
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
      return "providers";
    case "tasks":
    case "tools":
      return "tools";
    case "notifications":
    case "general":
    default:
      return "general";
  }
}
