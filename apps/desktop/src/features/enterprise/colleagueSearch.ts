import { pinyin } from "pinyin-pro";
import type { DraftColleague } from "../../lib/chat-drafts";
import { directoryColleagues, type ColleagueOption } from "./colleagueDirectory";
import { isOpenDelegation } from "./delegationState";
import type { DelegationView } from "./types";

export type { ColleagueOption } from "./colleagueDirectory";

function compact(value: string) {
  return value.toLowerCase().replace(/ü|u:/g, "v").normalize("NFD")
    .replace(/[\p{M}\s.'’_-]/gu, "");
}

export function indexColleagues(members: unknown[]) {
  return directoryColleagues(members).map((colleague) => {
    const { userId, displayName: name, description: position } = colleague;
    const parts = pinyin(name, {
      toneType: "none", type: "array", surname: "head", nonZh: "consecutive",
    }).flatMap((part) => part.split(/[\s._-]+/)).filter(Boolean);
    const full = compact(parts.join(""));
    const initials = compact(parts.map((part) => part[0]).join(""));
    return { colleague, keys: [compact(name), full, initials, full.replaceAll("v", "u"), compact(position), compact(userId.slice(-8))] };
  });
}

export function searchColleagues(index: ReturnType<typeof indexColleagues>, query: string) {
  const term = compact(query);
  const matches: ColleagueOption[][] = [[], [], []];
  for (const { keys, colleague } of index) {
    if (!term || keys.includes(term)) matches[0].push(colleague);
    else if (keys.some((key) => key.startsWith(term))) matches[1].push(colleague);
    else if (keys.some((key) => key.includes(term))) matches[2].push(colleague);
  }
  return matches.flat().slice(0, 60);
}

export interface DelegationOption {
  delegation: DelegationView;
  counterpart: DraftColleague;
}

export function buildPickerSearch(members: unknown[], rows: DelegationView[]) {
  const index = indexColleagues(members);
  const people = new Map(index.map((item) => [item.colleague.userId, item]));
  const open = rows
    .filter((d) => d.id && isOpenDelegation(d.status))
    .sort((a, b) => Date.parse(b.updatedAt) - Date.parse(a.updatedAt))
    .map((delegation) => {
      const id = delegation.direction === "inbound" ? delegation.senderUserId : delegation.recipientUserId;
      const person = people.get(id);
      const counterpart = person?.colleague ?? { userId: id, displayName: "", description: "" };
      const keys = [compact(delegation.title), compact(delegation.id), ...(person?.keys ?? [compact(id)])];
      return { delegation, counterpart, keys };
    });
  return (query: string) => {
    const term = compact(query);
    return {
      delegations: term ? open.filter(({ keys }) => keys.some((key) => key.includes(term))) : open,
      colleagues: searchColleagues(index, query),
    };
  };
}
