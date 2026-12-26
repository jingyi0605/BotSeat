import { useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  ArrowUpRight,
  CheckCircle2,
  Download,
  Ellipsis,
  EyeOff,
  Plug,
  Sparkles,
} from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import {
  Badge,
  Button,
  Card,
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
  IconButton,
} from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  BotTemplateCardState,
  BotTemplateMutationAction,
  BotTemplateRecipe,
} from "../../lib/types";
import { TemplateDetailsModal } from "./TemplateDetailsModal";

export interface SharedTemplateCardProps {
  messageId: string;
  cardState: BotTemplateCardState;
  version: number;
  recipe: BotTemplateRecipe;
  createdAt?: string;
  locale?: Locale;
  isEnterprise?: boolean;
  disabled?: boolean;
  api?: WorkspaceApi | null;
  onOpenBot?: (botId: string) => void;
  onRefreshWorkspace?: () => Promise<void> | void;
  onRefreshCard?: () => Promise<void> | void;
}

function createImportId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `tpl-import-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function safeDownloadFilename(name: string): string {
  const slug =
    name
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9\u4e00-\u9fa5_-]+/g, "-")
      .replace(/^-+|-+$/g, "") || "bot";
  return `${slug}-template.json`;
}

/**
 * Interactive shared bot role-template card rendered inside the desktop chat transcript.
 * Supports draft -> publish, published -> idempotent import (creates a new independent bot
 * owned exclusively by the importer), unpublish, read-only details drill-down, and JSON download.
 */
export function SharedTemplateCard({
  messageId,
  cardState: initialCardState,
  version,
  recipe,
  createdAt,
  locale = "zh-CN",
  isEnterprise = false,
  disabled = false,
  api = null,
  onOpenBot,
  onRefreshWorkspace,
  onRefreshCard,
}: SharedTemplateCardProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const inFlight = useRef(false);
  const [state, setState] = useState<BotTemplateCardState>(initialCardState);
  const [busy, setBusy] = useState(false);
  const [busyAction, setBusyAction] = useState<BotTemplateMutationAction | null>(null);
  const [error, setError] = useState("");
  const [importedBotId, setImportedBotId] = useState<string | null>(null);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [importId] = useState<string>(createImportId);

  useEffect(() => {
    setState(initialCardState);
  }, [initialCardState]);

  const act = async (action: BotTemplateMutationAction) => {
    if (inFlight.current || disabled) return;
    if (!api?.mutateSharedTemplate) {
      setError(t("botTemplateActionFailed"));
      return;
    }
    inFlight.current = true;
    setBusy(true);
    setBusyAction(action);
    setError("");
    try {
      const result = await api.mutateSharedTemplate(messageId, action, importId);
      const nextState = result.message?.metadata?.cardState;
      if (nextState === "draft" || nextState === "published" || nextState === "unpublished") {
        setState(nextState);
      } else if (action === "publish") {
        setState("published");
      } else if (action === "unpublish") {
        setState("unpublished");
      }
      const createdBotId = result.botId ?? result.bot?.id ?? null;
      if (action === "import" && createdBotId) {
        setImportedBotId(createdBotId);
        await onRefreshWorkspace?.();
      } else if (action === "publish" || action === "unpublish") {
        await onRefreshCard?.();
      }
    } catch (err) {
      setError(err instanceof Error && err.message ? err.message : t("botTemplateActionFailed"));
    } finally {
      inFlight.current = false;
      setBusy(false);
      setBusyAction(null);
    }
  };

  const handleDownload = async () => {
    setError("");
    try {
      const payload = api?.getSharedTemplateRecipe
        ? await api.getSharedTemplateRecipe(messageId)
        : recipe;
      const blob = new Blob([JSON.stringify(payload, null, 2)], { type: "application/json" });
      const url = URL.createObjectURL(blob);
      try {
        const link = document.createElement("a");
        link.href = url;
        link.download = safeDownloadFilename(recipe.profile.name);
        document.body.appendChild(link);
        link.click();
        link.remove();
      } finally {
        window.setTimeout(() => URL.revokeObjectURL(url), 10_000);
      }
    } catch {
      setError(t("botTemplateDownloadFailed"));
    }
  };

  const isDraft = state === "draft";
  const isPublished = state === "published";
  const isImported = Boolean(importedBotId);

  const badgeTone = isPublished ? "success" : isDraft ? "warning" : "neutral";
  const badgeLabel = isPublished
    ? t("botTemplateStatePublished")
    : isDraft
      ? t("botTemplateStateDraft")
      : t("botTemplateStateUnpublished");

  const primaryLabel = isImported
    ? t("botTemplateOpenBotBtn")
    : isDraft
      ? t("botTemplatePublishBtn")
      : isPublished
        ? t("botTemplateUseBtn")
        : null;

  const primaryLoadingLabel =
    busyAction === "publish" ? t("botTemplatePublishingBtn") : t("botTemplateImportingBtn");

  const handlePrimaryAction = () => {
    if (importedBotId) {
      setDetailsOpen(false);
      onOpenBot?.(importedBotId);
      return;
    }
    if (isDraft) {
      void act("publish");
    } else if (isPublished) {
      void act("import");
    }
  };

  const tintColor = /^#[0-9a-f]{6}$/i.test(recipe.profile.avatarColor ?? "")
    ? recipe.profile.avatarColor!
    : "var(--accent)";

  const memoryCount = recipe.memory.length;
  const skillCount = recipe.skills.length;
  const routineCount = recipe.routines.length;
  const pluginCount = recipe.plugins.length;

  const capabilityChips = [
    memoryCount > 0
      ? memoryCount === 1
        ? t("botTemplateMemorySingle")
        : tv("botTemplateMemoriesCount", { count: memoryCount })
      : null,
    skillCount > 0
      ? skillCount === 1
        ? t("botTemplateSkillSingle")
        : tv("botTemplateSkillsCount", { count: skillCount })
      : null,
    routineCount > 0
      ? routineCount === 1
        ? t("botTemplateRoutineSingle")
        : tv("botTemplateRoutinesCount", { count: routineCount })
      : null,
    pluginCount > 0
      ? pluginCount === 1
        ? t("botTemplatePluginSingle")
        : tv("botTemplatePluginsCount", { count: pluginCount })
      : null,
  ].filter((x): x is string => Boolean(x));

  const skillNames = recipe.skills.slice(0, 3).map((s) => s.name);
  const pluginNames = recipe.plugins.slice(0, 3).map((p) => p.name || p.pluginId);

  return (
    <>
      <Card
        className="w-full max-w-[340px] p-3.5 space-y-3"
        data-testid="card-bot-template"
        data-card-state={state}
      >
        {/* Header: Name + Version + State Badge */}
        <div className="flex items-center justify-between gap-2">
          <div className="min-w-0 flex-1 flex items-center gap-1.5">
            <strong className="truncate text-h3 text-[var(--text-primary)]">
              {recipe.profile.name}
            </strong>
            {version > 1 && (
              <span className="shrink-0 text-micro text-[var(--text-tertiary)]">
                {tv("botTemplateVersionLabel", { version })}
              </span>
            )}
          </div>
          <Badge tone={badgeTone} dot size="sm" data-testid="bot-template-state-badge">
            {badgeLabel}
          </Badge>
        </div>

        {/* Visual Avatar Preview Hero */}
        <button
          type="button"
          aria-label={tv("botTemplatePreviewAria", { name: recipe.profile.name })}
          onClick={() => setDetailsOpen(true)}
          style={{
            background: `linear-gradient(135deg, color-mix(in srgb, ${tintColor} 22%, var(--bg-surface-subtle)), color-mix(in srgb, ${tintColor} 5%, var(--bg-surface-subtle)))`,
          }}
          className="grid aspect-[16/9] w-full place-items-center rounded-[var(--radius-md)] border border-[var(--border-hairline)] transition-opacity hover:opacity-95 focus-visible:outline-none focus-visible:shadow-[var(--shadow-focus)]"
        >
          <BotAvatar
            icon={recipe.profile.avatarShape}
            color={recipe.profile.avatarColor}
            fallbackName={recipe.profile.name}
            size={84}
          />
        </button>

        {/* Role Instructions Summary */}
        {recipe.profile.description.trim() && (
          <p className="line-clamp-2 whitespace-pre-wrap text-body-sm text-[var(--text-secondary)]">
            {recipe.profile.description}
          </p>
        )}

        {/* Capability Summary (Memories / Skills / Routines / Plugins) */}
        {(capabilityChips.length > 0 || isEnterprise) && (
          <div className="flex flex-wrap items-center gap-1.5" data-testid="bot-template-summary">
            {isEnterprise && (
              <Badge tone="neutral" size="sm">
                {t("botTemplateEnterpriseBadge")}
              </Badge>
            )}
            {capabilityChips.map((chip) => (
              <Badge key={chip} tone="neutral" size="sm">
                {chip}
              </Badge>
            ))}
          </div>
        )}

        {(skillNames.length > 0 || pluginNames.length > 0) && (
          <div className="space-y-1 text-caption text-[var(--text-secondary)]">
            {skillNames.length > 0 && (
              <div className="flex items-center gap-1.5 min-w-0">
                <Sparkles className="w-3.5 h-3.5 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
                <span className="truncate">{skillNames.join(", ")}</span>
              </div>
            )}
            {pluginNames.length > 0 && (
              <div className="flex items-center gap-1.5 min-w-0">
                <Plug className="w-3.5 h-3.5 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
                <span className="truncate">{pluginNames.join(", ")}</span>
              </div>
            )}
          </div>
        )}

        {(isDraft || isEnterprise) && (
          <p className="text-caption text-[var(--text-tertiary)]" data-testid="bot-template-context-hint">
            {isDraft
              ? isEnterprise
                ? t("botTemplateEnterpriseDraftHint")
                : t("botTemplateDraftHint")
              : t("botTemplateEnterpriseHint")}
          </p>
        )}

        {/* Actions */}
        <div className="flex items-center gap-2 pt-0.5">
          {primaryLabel && (
            <Button
              variant="primary"
              size="sm"
              className="flex-1"
              loading={busy}
              loadingLabel={primaryLoadingLabel}
              disabled={disabled && !isImported}
              rightIcon={isImported ? <ArrowUpRight className="w-3.5 h-3.5" strokeWidth={1.9} /> : undefined}
              onClick={handlePrimaryAction}
              data-testid={
                isImported
                  ? "bot-template-open-bot"
                  : isDraft
                    ? "bot-template-publish"
                    : "bot-template-import"
              }
            >
              {primaryLabel}
            </Button>
          )}
          <Button
            variant="secondary"
            size="sm"
            className="flex-1"
            onClick={() => setDetailsOpen(true)}
            data-testid="bot-template-view-details"
          >
            {t("botTemplateViewDetailsBtn")}
          </Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <IconButton
                size="sm"
                variant="ghost"
                label={t("botTemplateActionsLabel")}
                data-testid="bot-template-more-actions"
              >
                <Ellipsis className="w-4 h-4" strokeWidth={1.75} />
              </IconButton>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuItem
                icon={<Download className="w-4 h-4" strokeWidth={1.75} />}
                onSelect={() => void handleDownload()}
              >
                {t("botTemplateDownloadJson")}
              </DropdownMenuItem>
              {isPublished && (
                <DropdownMenuItem
                  icon={<EyeOff className="w-4 h-4" strokeWidth={1.75} />}
                  disabled={busy || disabled}
                  onSelect={() => void act("unpublish")}
                >
                  {t("botTemplateUnpublish")}
                </DropdownMenuItem>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>

        {/* Imported Status Notice */}
        {isImported && (
          <div
            role="status"
            data-testid="bot-template-imported-status"
            className="flex items-start gap-1.5 rounded-[var(--radius-sm)] bg-[var(--bg-surface-subtle)] px-2.5 py-2 text-caption text-[var(--text-secondary)]"
          >
            <CheckCircle2
              className="w-3.5 h-3.5 mt-0.5 shrink-0 text-[var(--status-success-fg)]"
              strokeWidth={1.9}
            />
            <span>{t("botTemplateImportedNotice")}</span>
          </div>
        )}

        {/* Error Alert */}
        {error && (
          <div
            role="alert"
            className="flex items-start gap-1.5 text-caption text-[var(--status-danger-fg)]"
          >
            <AlertCircle className="w-3.5 h-3.5 mt-0.5 shrink-0" strokeWidth={1.75} />
            <span>{error}</span>
          </div>
        )}
      </Card>

      <TemplateDetailsModal
        recipe={recipe}
        version={version}
        open={detailsOpen}
        onOpenChange={setDetailsOpen}
        actionLabel={primaryLabel}
        actionLoadingLabel={primaryLoadingLabel}
        busy={busy}
        disabled={disabled && !isImported}
        onAction={handlePrimaryAction}
        updatedAt={createdAt}
        error={error}
        locale={locale}
        isEnterprise={isEnterprise}
      />
    </>
  );
}
