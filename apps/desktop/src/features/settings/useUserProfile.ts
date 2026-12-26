import { useEffect, useState } from "react";
import { translate, type AppMessageKey } from "../../i18n";
import { BotSeatApiError, type WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type { UserProfileView } from "../../lib/types";
import { useOptionalAuth } from "../../stores/auth";

const MAX_AVATAR_BYTES = 5 * 1024 * 1024;
export const MAX_DISPLAY_NAME_CHARS = 40;
export const ACCEPTED_AVATAR_TYPES = "image/png,image/jpeg,image/webp";

export type ProfileField = "displayName" | "addressName";

/**
 * Editable display name, bot form of address and avatar of the signed-in user (personal spaces
 * only; the account/user name itself is immutable). Keeps the active session user in sync.
 */
export function useUserProfile(params: {
  api: WorkspaceApi | null;
  locale: Locale;
  isEnterprise: boolean;
  fallbackName: string;
}) {
  const { api, locale, isEnterprise, fallbackName } = params;
  const t = (key: AppMessageKey) => translate(locale, key);
  const auth = useOptionalAuth();
  const updateSessionUser = auth?.updateSessionUser;
  const sessionUser = auth?.session?.user ?? null;

  const [profile, setProfile] = useState<UserProfileView | null>(null);
  const [editing, setEditing] = useState<ProfileField | null>(null);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const supported = !isEnterprise && Boolean(api?.getProfile);

  useEffect(() => {
    if (!supported || !api?.getProfile) return;
    let active = true;
    void api
      .getProfile()
      .then((next) => {
        if (!active) return;
        setProfile(next);
        updateSessionUser?.({ displayName: next.displayName, avatarUrl: next.avatarUrl });
      })
      .catch(() => {});
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, supported]);

  const editable = supported && profile?.editable !== false;
  const displayName = profile?.displayName || sessionUser?.displayName || fallbackName;
  const addressName = profile?.addressName ?? null;
  const avatarUrl = isEnterprise
    ? null
    : profile
      ? profile.avatarUrl
      : (sessionUser?.avatarUrl ?? null);

  const describeFailure = (err: unknown): string => {
    if (err instanceof BotSeatApiError) {
      // Routes missing on the server (older build) surface as 404/405.
      if (err.status === 404 || err.status === 405) return t("settingsProfileServerOutdated");
      const detail = err.code && err.code !== "unknown" ? err.code : `HTTP ${err.status}`;
      return `${t("settingsProfileSaveFailed")} (${detail})`;
    }
    return t("settingsProfileSaveFailed");
  };

  const run = async (task: () => Promise<UserProfileView>) => {
    setBusy(true);
    setError(null);
    try {
      const next = await task();
      setProfile(next);
      updateSessionUser?.({ displayName: next.displayName, avatarUrl: next.avatarUrl });
      return true;
    } catch (err) {
      setError(describeFailure(err));
      return false;
    } finally {
      setBusy(false);
    }
  };

  return {
    editable,
    displayName,
    addressName,
    avatarUrl,
    hasAvatar: Boolean(profile?.hasAvatar),
    editing,
    draft,
    setDraft,
    busy,
    error,
    startEdit: (field: ProfileField) => {
      setDraft(field === "displayName" ? displayName : (addressName ?? ""));
      setError(null);
      setEditing(field);
    },
    cancelEdit: () => setEditing(null),
    commit: async () => {
      const field = editing;
      if (!field || !api?.updateProfile) return;
      const next = draft.trim();
      const tooLong = Array.from(next).length > MAX_DISPLAY_NAME_CHARS;
      if (field === "displayName" ? !next || tooLong : tooLong) {
        setError(
          t(field === "displayName" ? "settingsProfileNameInvalid" : "settingsProfileAddressInvalid"),
        );
        return;
      }
      const current = field === "displayName" ? displayName : (addressName ?? "");
      if (next === current) {
        setEditing(null);
        return;
      }
      if (await run(() => api.updateProfile!({ [field]: next }))) setEditing(null);
    },
    pickFile: async (file: File | undefined) => {
      if (!file || !api?.uploadProfileAvatar) return;
      if (!/^image\/(png|jpeg|webp)$/.test(file.type) || file.size > MAX_AVATAR_BYTES) {
        setError(t("settingsProfileAvatarInvalid"));
        return;
      }
      const bytes = new Uint8Array(await file.arrayBuffer());
      await run(() => api.uploadProfileAvatar!(bytes, file.type));
    },
    removeAvatar: async () => {
      if (api?.deleteProfileAvatar) await run(() => api.deleteProfileAvatar!());
    },
  };
}
