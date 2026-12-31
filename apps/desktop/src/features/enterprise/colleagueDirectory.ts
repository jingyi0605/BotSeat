import { useEffect, useState } from "react";
import type { WorkspaceApi } from "../../lib/api-client";
import type { DraftColleague } from "../../lib/chat-drafts";
import { DELEGATION_DIRECTORY, normalizeDirectoryMember } from "./client";
import type { InstanceStatus } from "./types";

export type DirectoryContact = DraftColleague & { ambiguous?: boolean };
export type ColleagueOption = DirectoryContact & { instanceStatus: InstanceStatus };

export function directoryColleagues(members: unknown[]): ColleagueOption[] {
  const seen = new Set<string>();
  const eligible = members.map(normalizeDirectoryMember)
    .filter(({ userId, displayName, delegatable }) => {
      if (!delegatable || !userId || !displayName.trim() || seen.has(userId)) return false;
      seen.add(userId);
      return true;
    })
    .map(({ userId, displayName, title, instanceStatus }) => ({
      userId, instanceStatus, name: displayName.trim().replace(/\s+/g, " "), position: title ?? "",
    }));
  // Show a short ID only when the visible name and position cannot distinguish employees.
  const labels = new Set<string>();
  const duplicates = new Set<string>();
  for (const { name, position } of eligible) {
    const key = JSON.stringify([name, position]);
    if (labels.has(key)) duplicates.add(key);
    labels.add(key);
  }
  return eligible.map(({ userId, name, position, instanceStatus }) => {
    const ambiguous = duplicates.has(JSON.stringify([name, position]));
    const description = ambiguous
      ? [position, userId.slice(-8)].filter(Boolean).join(" · ")
      : position;
    return { userId, displayName: name, description, instanceStatus, ambiguous };
  });
}

// Resolve all historical notices together, only while their primary DM is open.
export function useDelegationContacts(api: WorkspaceApi | null | undefined, target: string | null) {
  const [directory, setDirectory] = useState<{
    target: string;
    api: WorkspaceApi;
    contacts: Map<string, DirectoryContact>;
  } | null>(null);
  useEffect(() => {
    setDirectory(null);
    if (!target || !api?.requestJson) return;
    const controller = new AbortController();
    void api.requestJson<{ members: unknown[] }>(DELEGATION_DIRECTORY, {
      method: "GET", signal: controller.signal,
    }).then((page) => {
      if (controller.signal.aborted) return;
      const contacts = new Map(directoryColleagues(page.members).map(({ userId, displayName, description, ambiguous }) =>
        [userId, { userId, displayName, description, ambiguous }]));
      setDirectory({ target, api, contacts });
    }).catch(() => {
      // A missing or unavailable directory must not prevent reading a notice.
    });
    return () => controller.abort();
  }, [api, target]);
  return target && directory?.target === target && directory.api === api ? directory.contacts : undefined;
}
