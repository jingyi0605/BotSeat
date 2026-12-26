import { useResolvedAvatarSrc } from "./BotAvatar";
import { cn } from "../../lib/cn";

/** Single-character initial (first Chinese character or letter) used without a profile photo. */
export function userInitials(name: string): string {
  const first = Array.from(name.trim())[0];
  return first ? first.toUpperCase() : "U";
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
