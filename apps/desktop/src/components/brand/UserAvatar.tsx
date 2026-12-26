import { useResolvedAvatarSrc } from "./BotAvatar";
import { cn } from "../../lib/cn";

/** Two-letter initials used when the user has not uploaded a profile photo. */
export function userInitials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "U";
  if (parts.length === 1) return Array.from(parts[0]).slice(0, 2).join("").toUpperCase();
  return `${Array.from(parts[0])[0] ?? ""}${Array.from(parts[1])[0] ?? ""}`.toUpperCase();
}

export interface UserAvatarProps {
  name: string;
  avatarUrl?: string | null;
  className?: string;
  testId?: string;
}

/** Round profile avatar: uploaded photo when available, otherwise initials. */
export function UserAvatar({ name, avatarUrl, className, testId }: UserAvatarProps) {
  const src = useResolvedAvatarSrc(avatarUrl);
  return (
    <span
      data-testid={testId}
      data-has-photo={src ? "true" : "false"}
      className={cn("grid place-items-center overflow-hidden rounded-full", className)}
    >
      {src ? (
        <img src={src} alt="" className="size-full object-cover" draggable={false} />
      ) : (
        <span>{userInitials(name)}</span>
      )}
    </span>
  );
}
