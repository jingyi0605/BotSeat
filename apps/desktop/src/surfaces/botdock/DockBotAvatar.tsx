import { BotAvatar } from "../../components/brand/BotAvatar";
import type { BotDockBotItem, BotDockRosterItem } from "./types";

/** A Bot's avatar exactly as the main window draws it: uploaded image, else its robot look. */
export function DockBotAvatar({
  bot,
  size,
  className,
}: {
  bot: Pick<BotDockBotItem | BotDockRosterItem, "name" | "icon" | "color" | "avatarDataUrl">;
  size: number;
  className?: string;
}) {
  return (
    <BotAvatar
      icon={bot.icon}
      color={bot.color}
      avatarUrl={bot.avatarDataUrl}
      fallbackName={bot.name}
      size={size}
      className={className}
    />
  );
}
