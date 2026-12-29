import { useCallback, useEffect, useRef, useState } from "react";
import { CalendarClock, CircleHelp, History, KeyRound, Plus, Share2, Trash2 } from "lucide-react";
import { Badge, Button, IconButton, Input, Spinner, Switch, Tooltip } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import { downloadBotTemplateJson } from "../../lib/bot-template";
import { hasIdentityDraftConflict } from "../../lib/memory-diff";
import type { Locale } from "../../lib/theme";
import type {
  BotRoutine,
  BotSummary,
  RoutineCredentialGrant,
  UpdateBotInput,
  VoiceSettingsFullView,
} from "../../lib/types";
import { resolveBotVoicePickerState } from "../../lib/voice-catalog";
import { BotProviderVoiceSelect } from "../voice/VoicePickers";
import { BotAvatarPicker } from "./BotAvatarPicker";
import { BotComputerSetting } from "./BotComputerSetting";
import { BotModelOverrideSelect } from "./BotModelOverrideSelect";
import { describeRoutineSchedule } from "./InspectorActivity";

interface ProfileDraft {
  name: string;
  title: string;
  description: string;
  voice: string;
}

const draftFromBot = (bot: BotSummary): ProfileDraft => ({
  name: bot.name,
  title: bot.title ?? "",
  description: bot.description ?? "",
  voice: bot.voice ?? "",
});

function FieldHeading({
  htmlFor,
  label,
  tip,
  action,
}: {
  htmlFor?: string;
  label: string;
  tip?: string;
  action?: React.ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-2 px-0.5">
      <div className="flex items-center gap-1">
        <label htmlFor={htmlFor} className="text-caption text-[var(--text-secondary)]">
          {label}
        </label>
        {tip && (
          <Tooltip content={tip} align="start">
            <button
              type="button"
              aria-label={tip}
              className="inline-flex size-4 items-center justify-center rounded-full text-[var(--text-tertiary)] hover:text-[var(--text-primary)] outline-none focus-visible:shadow-[var(--shadow-focus)]"
            >
              <CircleHelp size={12} strokeWidth={1.7} />
            </button>
          </Tooltip>
        )}
      </div>
      {action}
    </div>
  );
}

export interface BotSettingsPanelProps {
  api: WorkspaceApi | null;
  bot: BotSummary;
  locale: Locale;
  isEnterprise: boolean;
  onBotUpdated?: (bot: BotSummary) => void;
  onOpenRoutine: (routineId: string | null) => void;
  onOpenIdentityHistory: (bot: BotSummary) => void;
  onDeleteBot?: (bot: BotSummary) => void;
}

export function BotSettingsPanel({
  api,
  bot,
  locale,
  isEnterprise,
  onBotUpdated,
  onOpenRoutine,
  onOpenIdentityHistory,
  onDeleteBot,
}: BotSettingsPanelProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = useCallback(
    (key: AppMessageKey, vars: Record<string, string | number>) =>
      translateVars(locale, key, vars),
    [locale],
  );

  type SyncStatus = "idle" | "saving" | "error";

  const [liveBot, setLiveBot] = useState<BotSummary>(bot);
  const [draft, setDraft] = useState<ProfileDraft>(() => draftFromBot(bot));
  const [profileSync, setProfileSync] = useState<SyncStatus>("idle");
  const [mutatingNotify, setMutatingNotify] = useState(false);
  const [savingImageGen, setSavingImageGen] = useState(false);
  const [imageGenError, setImageGenError] = useState<string | null>(null);
  const [imageGenConfigured, setImageGenConfigured] = useState<boolean | null>(null);
  const [exporting, setExporting] = useState(false);
  const [exportFailed, setExportFailed] = useState(false);
  const [routines, setRoutines] = useState<BotRoutine[] | null>(null);
  const [voiceSettings, setVoiceSettings] = useState<VoiceSettingsFullView | null>(null);

  // Identity recognition uses explicit Save + concurrent conflict protection
  const [pendingIdentity, setPendingIdentity] = useState<string | null>(null);
  const [identityBase, setIdentityBase] = useState<string>(bot.instructions ?? "");
  const [identitySync, setIdentitySync] = useState<SyncStatus>("idle");

  const draftRef = useRef(draft);
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const revisionRef = useRef(0);

  // Sync external updates into liveBot while preserving unsaved identity drafts for conflict checks
  useEffect(() => {
    setLiveBot((prev) =>
      prev.id === bot.id
        ? {
            ...prev,
            ...bot,
            instructions: bot.instructions ?? prev.instructions ?? "",
          }
        : bot,
    );
  }, [bot]);

  // Fetch authoritative bot detail (full instructions, model, voice, targetComputerId) on mount/id change
  useEffect(() => {
    setDraft(draftFromBot(bot));
    draftRef.current = draftFromBot(bot);
    setPendingIdentity(null);
    setIdentityBase(bot.instructions ?? "");
    setIdentitySync("idle");
    setProfileSync("idle");
    if (!api?.getBotDetail) return;
    let active = true;
    void api
      .getBotDetail(bot.id)
      .then((detail) => {
        if (!active) return;
        setLiveBot(detail);
        const nextDraft = draftFromBot(detail);
        setDraft(nextDraft);
        draftRef.current = nextDraft;
        setIdentityBase(detail.instructions ?? "");
      })
      .catch(() => {});
    return () => {
      active = false;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, bot.id]);

  // Load routines for embedded automation section
  useEffect(() => {
    if (!api?.listBotRoutines) {
      setRoutines([]);
      return;
    }
    let active = true;
    setRoutines(null);
    void api
      .listBotRoutines(bot.id)
      .then((list) => {
        if (active) setRoutines(list);
      })
      .catch(() => {
        if (active) setRoutines([]);
      });
    return () => {
      active = false;
    };
  }, [api, bot.id]);

  // Load global voice settings so bot voice picker adapts to active TTS provider (personal mode only)
  useEffect(() => {
    setVoiceSettings(null);
    if (isEnterprise || !api?.getVoiceSettings) return;
    let active = true;
    void api
      .getVoiceSettings()
      .then((cfg) => {
        if (active) setVoiceSettings(cfg);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [api, isEnterprise, bot.id]);

  // Check if global image generation model is configured (personal mode only)
  useEffect(() => {
    setImageGenConfigured(null);
    if (isEnterprise || !liveBot.imageGenerationEnabled || !api?.getImageGenerationSettings) return;
    let active = true;
    void api
      .getImageGenerationSettings()
      .then((cfg) => {
        if (active) setImageGenConfigured(Boolean(cfg.model) && cfg.enabled !== false);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, [api, isEnterprise, liveBot.imageGenerationEnabled]);

  const applyUpdate = useCallback(
    async (input: UpdateBotInput): Promise<BotSummary | null> => {
      if (!api?.updateBot) return null;
      const updated = await api.updateBot(bot.id, input);
      setLiveBot(updated);
      onBotUpdated?.(updated);
      return updated;
    },
    [api, bot.id, onBotUpdated],
  );

  const persistProfile = useCallback(
    async (next: ProfileDraft) => {
      const reqRev = ++revisionRef.current;
      setProfileSync("saving");
      try {
        await applyUpdate({
          ...(next.name.trim() ? { name: next.name.trim() } : {}),
          title: next.title,
          description: next.description,
          ...(!isEnterprise ? { voice: next.voice.trim() || null } : {}),
        });
        if (reqRev === revisionRef.current) setProfileSync("idle");
      } catch {
        if (reqRev === revisionRef.current) setProfileSync("error");
      }
    },
    [applyUpdate, isEnterprise],
  );

  const queueProfile = useCallback(
    (next: ProfileDraft) => {
      draftRef.current = next;
      setDraft(next);
      if (timerRef.current) clearTimeout(timerRef.current);
      timerRef.current = setTimeout(() => {
        timerRef.current = null;
        void persistProfile(draftRef.current);
      }, 400);
    },
    [persistProfile],
  );

  const flushProfile = () => {
    if (!timerRef.current) return;
    clearTimeout(timerRef.current);
    timerRef.current = null;
    void persistProfile(draftRef.current);
  };

  const persistProfileRef = useRef(persistProfile);
  persistProfileRef.current = persistProfile;

  useEffect(
    () => () => {
      revisionRef.current += 1;
      if (!timerRef.current) return;
      clearTimeout(timerRef.current);
      timerRef.current = null;
      void persistProfileRef.current(draftRef.current).catch(() => {});
    },
    [bot.id],
  );

  const identityCurrent = liveBot.instructions ?? "";
  const identityConflict = hasIdentityDraftConflict(pendingIdentity, identityBase, identityCurrent);

  const saveIdentity = async (overwrite = false) => {
    if (
      pendingIdentity === null ||
      pendingIdentity === identityCurrent ||
      (identityConflict && !overwrite) ||
      identitySync === "saving"
    ) {
      return;
    }
    setIdentitySync("saving");
    try {
      const updated = await applyUpdate({ identityRecognition: pendingIdentity });
      if (!updated) {
        setIdentitySync("error");
        return;
      }
      setPendingIdentity(null);
      setIdentityBase(updated.instructions ?? pendingIdentity);
      setIdentitySync("idle");
    } catch {
      setIdentitySync("error");
    }
  };

  const shareTemplate = async () => {
    setExporting(true);
    setExportFailed(false);
    try {
      const botRoutines = (await api?.listBotRoutines?.(bot.id)) ?? routines ?? [];
      downloadBotTemplateJson(liveBot, botRoutines);
    } catch {
      setExportFailed(true);
    } finally {
      setExporting(false);
    }
  };

  const notificationsChecked =
    liveBot.notificationsEnabled ?? liveBot.notifyLevel !== "off";

  return (
    <div className="flex flex-col gap-5 px-4 pt-3 pb-6" data-testid="bot-settings-panel">
      <BotAvatarPicker
        bot={liveBot}
        locale={locale}
        onSaveRobotLook={async ({ icon, color }) => {
          await applyUpdate({ icon, color });
        }}
        onUploadPhoto={
          api?.uploadBotAvatar
            ? async (bytes, mimeType) => {
                const updated = await api.uploadBotAvatar!(bot.id, bytes, mimeType);
                if (updated) {
                  setLiveBot(updated);
                  onBotUpdated?.(updated);
                }
              }
            : undefined
        }
        onDeletePhoto={
          api?.deleteBotAvatar
            ? async () => {
                const updated = await api.deleteBotAvatar!(bot.id);
                if (updated) {
                  setLiveBot(updated);
                  onBotUpdated?.(updated);
                }
              }
            : undefined
        }
      />

      {/* Profile section */}
      <div className="bs-inspector-settings-group !border-t-0 !pt-0">
        <h3 className="bs-inspector-settings-heading">{t("botSettingsProfileSection")}</h3>

        <div className="flex flex-col gap-1">
          <FieldHeading htmlFor={`bot-name-${bot.id}`} label={t("botSettingsNameLabel")} />
          <Input
            id={`bot-name-${bot.id}`}
            aria-label={t("botSettingsNameLabel")}
            value={draft.name}
            placeholder={t("botSettingsNamePlaceholder")}
            maxLength={120}
            onChange={(e) => queueProfile({ ...draft, name: e.target.value })}
            onBlur={() => {
              if (!draftRef.current.name.trim()) {
                const restored = { ...draftRef.current, name: liveBot.name };
                draftRef.current = restored;
                setDraft(restored);
              }
              flushProfile();
            }}
          />
        </div>

        <div className="flex flex-col gap-1">
          <FieldHeading htmlFor={`bot-title-${bot.id}`} label={t("botSettingsTitleLabel")} />
          <Input
            id={`bot-title-${bot.id}`}
            aria-label={t("botSettingsTitleLabel")}
            value={draft.title}
            placeholder={t("botSettingsTitlePlaceholder")}
            maxLength={120}
            onChange={(e) => queueProfile({ ...draft, title: e.target.value })}
            onBlur={flushProfile}
          />
        </div>

        <div className="flex flex-col gap-1">
          <FieldHeading
            htmlFor={`bot-desc-${bot.id}`}
            label={t("botSettingsDescriptionLabel")}
            tip={t("botSettingsDescriptionTip")}
          />
          <textarea
            id={`bot-desc-${bot.id}`}
            aria-label={t("botSettingsDescriptionLabel")}
            className="bs-inspector-textarea min-h-20 resize-none"
            maxLength={2000}
            value={draft.description}
            placeholder={t("botSettingsDescriptionPlaceholder")}
            onChange={(e) => queueProfile({ ...draft, description: e.target.value })}
            onBlur={flushProfile}
          />
        </div>

        {/* Identity recognition */}
        <div className="flex flex-col gap-1.5">
          <FieldHeading
            htmlFor={`bot-identity-${bot.id}`}
            label={t("botSettingsIdentityLabel")}
            tip={t("botSettingsIdentityTip")}
            action={
              <Tooltip content={t("botSettingsIdentityHistory")}>
                <IconButton
                  label={t("botSettingsIdentityHistory")}
                  size="sm"
                  data-testid="bot-identity-history-btn"
                  onClick={() => onOpenIdentityHistory(liveBot)}
                >
                  <History size={14} strokeWidth={1.8} />
                </IconButton>
              </Tooltip>
            }
          />
          <textarea
            id={`bot-identity-${bot.id}`}
            aria-label={t("botSettingsIdentityLabel")}
            className="bs-inspector-textarea min-h-32 resize-y"
            disabled={identitySync === "saving"}
            maxLength={20000}
            placeholder={t("botSettingsIdentityPlaceholder")}
            value={pendingIdentity ?? identityCurrent}
            onChange={(ev) => {
              if (pendingIdentity === null) setIdentityBase(identityCurrent);
              const nextVal = ev.target.value;
              setPendingIdentity(nextVal === identityCurrent ? null : nextVal);
              setIdentitySync("idle");
            }}
          />

          {identityConflict ? (
            <div
              role="alert"
              className="flex flex-col gap-2 rounded-[var(--radius-md)] bg-[var(--status-danger-bg)] p-2.5"
            >
              <p className="text-caption text-[var(--status-danger-text)]">
                {t("botSettingsIdentityConflict")}
              </p>
              <div className="flex justify-end gap-2">
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={identitySync === "saving"}
                  onClick={() => {
                    setPendingIdentity(null);
                    setIdentityBase(identityCurrent);
                    setIdentitySync("idle");
                  }}
                >
                  {t("botSettingsIdentityDiscard")}
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  loading={identitySync === "saving"}
                  onClick={() => void saveIdentity(true)}
                >
                  {t("botSettingsIdentityOverwrite")}
                </Button>
              </div>
            </div>
          ) : (
            pendingIdentity !== null &&
            pendingIdentity !== identityCurrent && (
              <div className="flex justify-end">
                <Button
                  size="sm"
                  variant="secondary"
                  loading={identitySync === "saving"}
                  data-testid="bot-identity-save-btn"
                  onClick={() => void saveIdentity()}
                >
                  {t("save")}
                </Button>
              </div>
            )
          )}

          {identitySync === "error" && (
            <p role="alert" className="text-caption text-[var(--status-danger-text)]">
              {t("botSettingsSaveError")}
            </p>
          )}
        </div>

        {/* Voice (hidden in enterprise space) */}
        {!isEnterprise && (() => {
          const voicePicker = voiceSettings ? resolveBotVoicePickerState(voiceSettings) : null;
          if (voicePicker?.hidden) return null;
          return (
            <div className="flex flex-col gap-1">
              <FieldHeading
                htmlFor={`bot-voice-${bot.id}`}
                label={t("botSettingsVoiceLabel")}
                tip={t("botSettingsVoiceTip")}
              />
              {voicePicker && voicePicker.ttsKind !== "compatible" ? (
                <BotProviderVoiceSelect
                  ttsKind={voicePicker.ttsKind}
                  value={draft.voice}
                  defaultVoiceId={voicePicker.defaultVoiceId}
                  locale={locale}
                  variant="inspector"
                  onChange={(nextVoice) => {
                    const next = { ...draft, voice: nextVoice };
                    draftRef.current = next;
                    setDraft(next);
                    if (timerRef.current) {
                      clearTimeout(timerRef.current);
                      timerRef.current = null;
                    }
                    void persistProfile(next);
                  }}
                />
              ) : (
                <Input
                  id={`bot-voice-${bot.id}`}
                  aria-label={t("botSettingsVoiceLabel")}
                  maxLength={200}
                  value={draft.voice}
                  placeholder={t("botSettingsVoicePlaceholder")}
                  onChange={(e) => queueProfile({ ...draft, voice: e.target.value })}
                  onBlur={flushProfile}
                />
              )}
            </div>
          );
        })()}

        {/* Notifications */}
        <div className="flex items-center justify-between gap-3 py-1">
          <label
            htmlFor={`bot-notify-${bot.id}`}
            className="text-body-sm text-[var(--text-primary)]"
          >
            {t("botSettingsNotificationsLabel")}
          </label>
          <Switch
            id={`bot-notify-${bot.id}`}
            ariaLabel={t("botSettingsNotificationsLabel")}
            checked={notificationsChecked}
            disabled={mutatingNotify}
            onCheckedChange={async (checked) => {
              setMutatingNotify(true);
              try {
                await applyUpdate({ notificationsEnabled: checked });
              } catch {
                setProfileSync("error");
              } finally {
                setMutatingNotify(false);
              }
            }}
          />
        </div>

        {profileSync === "error" && (
          <p role="alert" className="text-caption text-[var(--status-danger-text)]">
            {t("botSettingsSaveError")}
          </p>
        )}
      </div>

      {/* Model override — strictly hidden in enterprise space */}
      {!isEnterprise && (
        <div className="bs-inspector-settings-group">
          <h3 className="bs-inspector-settings-heading">{t("botSettingsModelSection")}</h3>
          <FieldHeading
            label={t("botSettingsModelLabel")}
            tip={t("botSettingsModelTip")}
          />
          <BotModelOverrideSelect
            api={api}
            locale={locale}
            value={liveBot.model ?? null}
            effectiveModel={liveBot.effectiveModel ?? null}
            fallbackWarning={liveBot.inferenceFallback}
            onChange={async (model) => {
              await applyUpdate({ model });
            }}
          />
        </div>
      )}

      {/* Cloud computer binding */}
      <BotComputerSetting
        api={api}
        locale={locale}
        isEnterprise={isEnterprise}
        environmentMode={liveBot.environmentMode ?? null}
        assignedComputerId={liveBot.targetComputerId ?? null}
        onChange={async (selection) => {
          await applyUpdate(selection);
        }}
      />

      {/* Image generation */}
      <div className="bs-inspector-settings-group">
        <div className="flex items-center justify-between gap-3">
          <label
            htmlFor={`bot-image-gen-${bot.id}`}
            className="text-body-sm text-[var(--text-primary)]"
          >
            {t("botSettingsImageGenLabel")}
          </label>
          <Switch
            id={`bot-image-gen-${bot.id}`}
            ariaLabel={t("botSettingsImageGenLabel")}
            checked={liveBot.imageGenerationEnabled !== false}
            disabled={savingImageGen}
            onCheckedChange={async (checked) => {
              setSavingImageGen(true);
              setImageGenError(null);
              try {
                await applyUpdate({ imageGenerationEnabled: checked });
              } catch {
                setImageGenError(t("botSettingsImageGenSaveFailed"));
              } finally {
                setSavingImageGen(false);
              }
            }}
          />
        </div>
        {!isEnterprise && liveBot.imageGenerationEnabled !== false && imageGenConfigured === false && (
          <p className="text-caption text-[var(--text-tertiary)]">
            {t("botSettingsImageGenNeedConfig")}
          </p>
        )}
        {imageGenError && (
          <p role="alert" className="text-caption text-[var(--status-danger-text)]">
            {imageGenError}
          </p>
        )}
      </div>

      {/* Embedded automation / routines */}
      <div className="bs-inspector-settings-group">
        <div className="flex items-center justify-between">
          <h3 className="bs-inspector-settings-heading !mb-0">
            {t("botSettingsAutomationSection")}
          </h3>
          <IconButton
            label={t("inspectorNewRoutine")}
            size="sm"
            onClick={() => onOpenRoutine(null)}
          >
            <Plus size={14} strokeWidth={1.8} />
          </IconButton>
        </div>
        {routines === null ? (
          <div className="flex justify-center py-3 text-[var(--text-tertiary)]">
            <Spinner size={14} />
          </div>
        ) : routines.length === 0 ? (
          <p className="text-caption text-[var(--text-tertiary)]">{t("inspectorRoutinesEmpty")}</p>
        ) : (
          <ul className="flex flex-col gap-0.5">
            {routines.map((routine) => (
              <li key={routine.id}>
                <button
                  type="button"
                  onClick={() => onOpenRoutine(routine.id)}
                  className="bs-inspector-routine w-full rounded-[var(--radius-md)] px-1.5 text-left transition-colors hover:bg-[var(--bg-surface-subtle)]"
                  data-paused={routine.enabled ? undefined : ""}
                >
                  <span className="bs-inspector-routine-icon" aria-hidden="true">
                    <CalendarClock strokeWidth={1.8} />
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-body-sm font-medium text-[var(--text-primary)]">
                      {routine.name}
                    </span>
                    <span className="block truncate text-caption text-[var(--text-tertiary)]">
                      {[
                        describeRoutineSchedule(routine, locale, tv),
                        routine.enabled ? null : t("routinePaused"),
                      ]
                        .filter(Boolean)
                        .join(" · ")}
                    </span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>

      {/* Spec 010.4.1 — Remembered routine credential grants (view & revoke) */}
      <RoutineCredentialGrantsBlock api={api} botId={bot.id} locale={locale} />

      {/* Footer actions */}
      <div className="bs-inspector-settings-group flex flex-col gap-1">
        <button
          type="button"
          disabled={exporting}
          onClick={() => void shareTemplate()}
          className="bs-inspector-action-row"
        >
          <Share2 size={15} strokeWidth={1.75} className="text-[var(--text-secondary)]" />
          <span>{exporting ? t("botSettingsShareTemplateBusy") : t("botSettingsShareTemplate")}</span>
        </button>
        {exportFailed && (
          <p role="alert" className="px-2 text-caption text-[var(--status-danger-text)]">
            {t("botSettingsShareTemplateFailed")}
          </p>
        )}

        {onDeleteBot && (
          <Tooltip
            content={t("botSettingsPrimaryDeleteHint")}
            disabled={!liveBot.isPrimary}
          >
            <button
              type="button"
              disabled={Boolean(liveBot.isPrimary)}
              onClick={() => onDeleteBot(liveBot)}
              className="bs-inspector-action-row text-[var(--status-danger-text)] disabled:opacity-45"
            >
              <Trash2 size={15} strokeWidth={1.75} />
              <span>{t("botSettingsDeleteBot")}</span>
            </button>
          </Tooltip>
        )}
      </div>
    </div>
  );
}

function RoutineCredentialGrantsBlock({
  api,
  botId,
  locale,
}: {
  api: WorkspaceApi | null;
  botId: string;
  locale: Locale;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);
  const [grants, setGrants] = useState<RoutineCredentialGrant[] | null>(null);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [errorText, setErrorText] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    if (!api?.listRoutineCredentialGrants) {
      setGrants([]);
      return;
    }
    setGrants(null);
    setErrorText(null);
    api
      .listRoutineCredentialGrants(botId)
      .then((list) => {
        if (!cancelled) setGrants(list);
      })
      .catch(() => {
        if (!cancelled) setGrants([]);
      });
    return () => {
      cancelled = true;
    };
  }, [api, botId]);

  const handleRevoke = async (grantId: string) => {
    if (!api?.revokeRoutineCredentialGrant) return;
    setRevokingId(grantId);
    setErrorText(null);
    try {
      await api.revokeRoutineCredentialGrant(grantId);
      setGrants((cur) => (cur ? cur.filter((g) => g.id !== grantId) : cur));
    } catch {
      setErrorText(t("botSettingsRoutineCredsRevokeFailed"));
    } finally {
      setRevokingId(null);
    }
  };

  if (grants !== null && grants.length === 0) {
    return null;
  }

  return (
    <div className="bs-inspector-settings-group" data-testid="bot-routine-credential-grants">
      <h3 className="bs-inspector-settings-heading">{t("botSettingsRoutineCredsHeading")}</h3>
      {grants === null ? (
        <div className="flex justify-center py-2 text-[var(--text-tertiary)]">
          <Spinner size={14} />
        </div>
      ) : (
        <ul className="flex flex-col gap-1.5">
          {grants.map((grant) => {
            const providerLabel =
              grant.provider === "1password"
                ? "1Password"
                : grant.provider === "bitwarden"
                  ? "Bitwarden"
                  : grant.provider;
            const notReady =
              grant.connectionStatus && grant.connectionStatus !== "ready";
            const expTime = grant.expiresAt
              ? (() => {
                  const d = new Date(grant.expiresAt);
                  return Number.isNaN(d.getTime())
                    ? null
                    : d.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });
                })()
              : null;
            const scopeLabel = grant.expiresAt
              ? expTime
                ? tv("botSettingsRoutineCredsTagTemp", { time: expTime })
                : t("cardCredApprovalTempBadgePlain")
              : t("botSettingsRoutineCredsTagPermanent");
            return (
              <li
                key={grant.id}
                className="flex items-start justify-between gap-2 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-surface-subtle)] px-2.5 py-2"
              >
                <div className="min-w-0 flex-1 space-y-0.5">
                  <div className="flex items-center gap-1.5 min-w-0 flex-wrap">
                    <KeyRound size={13} strokeWidth={1.75} className="shrink-0 text-[var(--text-secondary)]" />
                    <span className="truncate text-body-sm font-medium text-[var(--text-primary)]">
                      {grant.itemTitle || grant.targetHostname}
                    </span>
                    <Badge tone={grant.allowInRoutines ? "info" : "neutral"} size="sm">
                      {scopeLabel}
                    </Badge>
                    {notReady && (
                      <Badge tone="warning" size="sm">
                        {t("botSettingsRoutineCredsDisconnected")}
                      </Badge>
                    )}
                  </div>
                  <div className="truncate text-caption text-[var(--text-tertiary)] font-mono">
                    {[providerLabel, grant.targetHostname, grant.allowedFields.join(", ")]
                      .filter(Boolean)
                      .join(" · ")}
                  </div>
                </div>
                <Button
                  variant="ghost"
                  size="sm"
                  loading={revokingId === grant.id}
                  disabled={revokingId !== null}
                  onClick={() => void handleRevoke(grant.id)}
                >
                  {t("botSettingsRoutineCredsRevoke")}
                </Button>
              </li>
            );
          })}
        </ul>
      )}
      {errorText && (
        <p role="alert" className="text-caption text-[var(--status-danger-text)]">
          {errorText}
        </p>
      )}
    </div>
  );
}
