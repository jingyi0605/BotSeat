import type { ReactNode } from "react";
import { UserRound, X } from "lucide-react";
import { BOT_TONES, botToneVar } from "../../components/brand/BotAvatar";
import { UserAvatar } from "../../components/brand/UserAvatar";
import type { DraftColleague } from "../../lib/chat-drafts";
import { directoryColleagues } from "./colleagueDirectory";
import type { DirectoryMember } from "./types";

type Identity = Pick<DraftColleague, "userId" | "displayName">;

export function colleagueName({ userId, displayName }: Identity) {
  if (displayName && displayName !== userId) return displayName;
  return userId.length > 16 ? "#" + userId.slice(-8) : userId || "—";
}

export function ColleagueAvatar({ person }: { person: Identity }) {
  let tone = 0;
  for (const char of person.userId) tone = (tone * 31 + char.charCodeAt(0)) >>> 0;
  const known = person.displayName && person.displayName !== person.userId;
  return (
    <span
      aria-hidden="true"
      className="bs-colleague-avatar"
      style={{ background: botToneVar(known ? BOT_TONES[tone % BOT_TONES.length] : "slate") }}
    >
      {known ? <UserAvatar name={person.displayName} className="size-full" /> : <UserRound className="size-3" />}
    </span>
  );
}

export function colleagueSelectOptions(members: DirectoryMember[]) {
  return directoryColleagues(members).map((person) => ({
    value: person.userId,
    label: colleagueName(person),
    description: person.description || undefined,
    icon: <ColleagueAvatar person={person} />,
  }));
}

export function ColleagueTag({ person, children, remove, verify }: {
  person: DraftColleague;
  children?: ReactNode;
  remove?: { label: string; onClick: () => void };
  verify?: boolean;
}) {
  const name = colleagueName(person);
  const suffix = verify && person.userId && person.displayName && person.userId !== person.displayName &&
    !person.description.endsWith(" · " + person.userId.slice(-8))
    ? "#" + person.userId.slice(-8) : "";
  return (
    <span
      className="bs-colleague-tag"
      title={[person.displayName, person.description, person.userId].filter(Boolean).join(" · ")}
    >
      <ColleagueAvatar person={person} />
      <span className="truncate font-medium">{name}</span>
      {children}
      {person.description && <span className="bs-colleague-position truncate">{person.description}</span>}
      {suffix && <span className="shrink-0 text-[11px] text-[var(--text-tertiary)]">{suffix}</span>}
      {remove && (
        <button type="button" className="bs-colleague-remove" aria-label={remove.label} onClick={remove.onClick}>
          <X aria-hidden="true" className="size-3.5" />
        </button>
      )}
    </span>
  );
}
