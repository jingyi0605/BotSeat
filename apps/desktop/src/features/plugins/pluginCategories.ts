import {
  BellRing,
  Briefcase,
  Code2,
  HardDrive,
  House,
  KeyRound,
  MapPin,
  MessageCircle,
  Puzzle,
  type LucideIcon,
} from "lucide-react";
import type { AppMessageKey } from "../../i18n";
import { PLUGIN_CATEGORY_IDS, type PluginCategoryId } from "../../lib/types";

export interface PluginCategoryMeta {
  id: PluginCategoryId;
  label: AppMessageKey;
  description: AppMessageKey;
  icon: LucideIcon;
  /** Hue driving the tinted plugin mark; `sat` softens the neutral custom bucket. */
  hue: number;
  sat: number;
}

/**
 * Fixed marketplace taxonomy shared with the server (`plugin_category` in
 * `botseat-plugins`). Order here is the display order in the rail.
 */
export const PLUGIN_CATEGORIES: readonly PluginCategoryMeta[] = [
  { id: "messaging", label: "pcCatMessaging", description: "pcCatMessagingDesc", icon: MessageCircle, hue: 146, sat: 62 },
  { id: "office", label: "pcCatOffice", description: "pcCatOfficeDesc", icon: Briefcase, hue: 214, sat: 78 },
  { id: "notification", label: "pcCatNotification", description: "pcCatNotificationDesc", icon: BellRing, hue: 24, sat: 88 },
  { id: "developer", label: "pcCatDeveloper", description: "pcCatDeveloperDesc", icon: Code2, hue: 262, sat: 70 },
  { id: "storage", label: "pcCatStorage", description: "pcCatStorageDesc", icon: HardDrive, hue: 190, sat: 72 },
  { id: "smart_home", label: "pcCatSmartHome", description: "pcCatSmartHomeDesc", icon: House, hue: 42, sat: 90 },
  { id: "maps", label: "pcCatMaps", description: "pcCatMapsDesc", icon: MapPin, hue: 340, sat: 72 },
  { id: "security", label: "pcCatSecurity", description: "pcCatSecurityDesc", icon: KeyRound, hue: 4, sat: 72 },
  { id: "custom", label: "pcCatCustom", description: "pcCatCustomDesc", icon: Puzzle, hue: 222, sat: 12 },
];

const BY_ID = new Map(PLUGIN_CATEGORIES.map((c) => [c.id, c]));

export function categoryMeta(id: PluginCategoryId | undefined): PluginCategoryMeta {
  return BY_ID.get(id ?? "custom") ?? BY_ID.get("custom")!;
}

export { PLUGIN_CATEGORY_IDS };
