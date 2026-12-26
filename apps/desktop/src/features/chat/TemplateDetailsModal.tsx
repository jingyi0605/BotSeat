import { useEffect, useState } from "react";
import { ChevronLeft, ChevronRight, Globe, LockKeyhole, Plug } from "lucide-react";
import { BotAvatar } from "../../components/brand/BotAvatar";
import { Button, IconButton, Modal } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import type { Locale } from "../../lib/theme";
import type { BotTemplateRecipe } from "../../lib/types";

type DetailPage =
  | { kind: "overview" }
  | { kind: "context" }
  | { kind: "routines" }
  | { kind: "integrations" }
  | {
      kind: "content";
      title: string;
      description?: string;
      content: string;
      parent: "context" | "routines";
    };

export interface TemplateDetailsModalProps {
  recipe: BotTemplateRecipe;
  version: number;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  actionLabel: string | null;
  actionLoadingLabel?: string;
  busy: boolean;
  disabled?: boolean;
  onAction: () => void;
  updatedAt?: string;
  error: string;
  locale?: Locale;
  isEnterprise?: boolean;
}

/**
 * Read-only drill-down modal for reviewing a shared bot role-template snapshot.
 * Reviewing or importing never modifies the source bot.
 */
export function TemplateDetailsModal({
  recipe,
  version,
  open,
  onOpenChange,
  actionLabel,
  actionLoadingLabel,
  busy,
  disabled = false,
  onAction,
  updatedAt,
  error,
  locale = "zh-CN",
  isEnterprise = false,
}: TemplateDetailsModalProps) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const tv = (key: AppMessageKey, vars: Record<string, string | number>) =>
    translateVars(locale, key, vars);

  const [page, setPage] = useState<DetailPage>({ kind: "overview" });

  useEffect(() => {
    if (open) {
      setPage({ kind: "overview" });
    }
  }, [open]);

  const memory = recipe.memory ?? [];
  const skills = recipe.skills ?? [];
  const routines = recipe.routines ?? [];
  const plugins = recipe.plugins ?? [];
  const descriptionTrimmed = recipe.profile.description.trim();

  const contextParts = [
    descriptionTrimmed ? t("botTemplateDetailsInstructions") : "",
    memory.length > 0 ? t("botTemplateDetailsMemories") : "",
    skills.length > 0 ? t("botTemplateDetailsSkills") : "",
  ].filter(Boolean);
  const contextSummary = contextParts.join(locale === "zh-CN" ? "、" : ", ");

  const updatedDate = updatedAt ? new Date(updatedAt) : null;
  const updatedLabel =
    updatedDate && Number.isFinite(updatedDate.getTime())
      ? new Intl.DateTimeFormat(locale, { month: "short", day: "numeric" }).format(updatedDate)
      : null;

  const firstRoutineName = routines[0]?.name || routines[0]?.slug || "";
  const routinesSummary =
    routines.length === 1
      ? firstRoutineName
      : routines.length > 1
        ? tv("botTemplateDetailsMoreRoutines", {
            name: firstRoutineName,
            count: routines.length - 1,
          })
        : "";

  const integrationsSummary = plugins.map((p) => p.name || p.pluginId).join(", ");

  const modalTitle =
    page.kind === "overview"
      ? recipe.profile.name
      : page.kind === "content"
        ? page.title
        : page.kind === "context"
          ? t("botTemplateDetailsContext")
          : page.kind === "routines"
            ? t("botTemplateDetailsRoutines")
            : t("botTemplateDetailsIntegrations");

  const backAriaLabel =
    page.kind === "content"
      ? page.parent === "context"
        ? t("botTemplateDetailsBackContext")
        : t("botTemplateDetailsBackRoutines")
      : t("botTemplateDetailsBackOverview");

  const showPublicVisibility = !isEnterprise && recipe.visibility === "public";
  const visibilityLabel = isEnterprise
    ? t("botTemplateVisibilityEnterprise")
    : showPublicVisibility
      ? t("botTemplateVisibilityPublic")
      : t("botTemplateVisibilityTeam");
  const visibilityHint = isEnterprise
    ? t("botTemplateVisibilityEnterpriseHint")
    : showPublicVisibility
      ? t("botTemplateVisibilityPublicHint")
      : t("botTemplateVisibilityTeamHint");

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      size="sm"
      maxWidthClass="max-w-[440px]"
      closeLabel={t("botTemplateDetailsClose")}
      title={
        <div className="flex items-center gap-2 min-w-0">
          {page.kind !== "overview" && (
            <IconButton
              size="sm"
              variant="ghost"
              label={backAriaLabel}
              onClick={() =>
                setPage(
                  page.kind === "content" ? { kind: page.parent } : { kind: "overview" },
                )
              }
            >
              <ChevronLeft className="w-4 h-4" strokeWidth={1.75} />
            </IconButton>
          )}
          <span className="truncate">{modalTitle}</span>
        </div>
      }
      description={
        page.kind === "overview"
          ? `${tv("botTemplateVersionLabel", { version })}${
              updatedLabel ? ` · ${tv("botTemplateLastUpdated", { date: updatedLabel })}` : ""
            }`
          : undefined
      }
      footer={
        <div className="flex items-center justify-between gap-3 w-full">
          <span
            className="flex items-center gap-1.5 text-caption text-[var(--text-secondary)] min-w-0"
            title={visibilityHint}
          >
            {showPublicVisibility ? (
              <Globe className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
            ) : (
              <LockKeyhole className="w-3.5 h-3.5 shrink-0" strokeWidth={1.75} />
            )}
            <span className="truncate">{visibilityLabel}</span>
          </span>
          {actionLabel && (
            <Button
              variant="primary"
              size="sm"
              loading={busy}
              loadingLabel={actionLoadingLabel}
              disabled={disabled}
              onClick={onAction}
              data-testid="template-details-primary-action"
            >
              {actionLabel}
            </Button>
          )}
        </div>
      }
    >
      <div className="space-y-4" data-testid="template-details-modal" data-page={page.kind}>
        {page.kind === "overview" && (
          <>
            <div className="flex flex-col items-center text-center gap-2 pt-1">
              <BotAvatar
                icon={recipe.profile.avatarShape}
                color={recipe.profile.avatarColor}
                fallbackName={recipe.profile.name}
                size={68}
              />
              {descriptionTrimmed && (
                <p className="text-body-sm text-[var(--text-secondary)] whitespace-pre-wrap break-words max-w-full">
                  {descriptionTrimmed}
                </p>
              )}
              <p className="text-micro text-[var(--text-tertiary)]">
                {t("botTemplateDetailsReadOnlyHint")}
              </p>
            </div>

            {(contextParts.length > 0 || routines.length > 0 || plugins.length > 0) && (
              <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] divide-y divide-[var(--border-hairline)] overflow-hidden">
                {contextParts.length > 0 && (
                  <TemplateNavRow
                    testId="template-row-context"
                    title={t("botTemplateDetailsContext")}
                    description={contextSummary}
                    onClick={() => setPage({ kind: "context" })}
                  />
                )}
                {routines.length > 0 && (
                  <TemplateNavRow
                    testId="template-row-routines"
                    title={t("botTemplateDetailsRoutines")}
                    description={routinesSummary}
                    onClick={() => setPage({ kind: "routines" })}
                  />
                )}
                {plugins.length > 0 && (
                  <TemplateNavRow
                    testId="template-row-integrations"
                    title={t("botTemplateDetailsIntegrations")}
                    description={integrationsSummary}
                    onClick={() => setPage({ kind: "integrations" })}
                  />
                )}
              </div>
            )}
          </>
        )}

        {page.kind === "context" && (
          <div className="space-y-4">
            {descriptionTrimmed && (
              <section className="space-y-1.5">
                <div className="text-caption font-medium text-[var(--text-secondary)]">
                  {t("botTemplateDetailsInstructions")}
                </div>
                <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm text-[var(--text-primary)] whitespace-pre-wrap break-words">
                  {recipe.profile.description}
                </div>
              </section>
            )}

            {memory.length > 0 && (
              <section className="space-y-1.5">
                <div className="text-caption font-medium text-[var(--text-secondary)]">
                  {t("botTemplateDetailsMemories")} ({memory.length})
                </div>
                <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] divide-y divide-[var(--border-hairline)] overflow-hidden">
                  {memory.map((item, idx) => (
                    <TemplateNavRow
                      key={`${idx}:${item.content}`}
                      testId={`template-memory-${idx}`}
                      title={item.content}
                      description={item.kind}
                      onClick={() =>
                        setPage({
                          kind: "content",
                          title: t("botTemplateDetailsMemories"),
                          content: item.content,
                          parent: "context",
                        })
                      }
                    />
                  ))}
                </div>
              </section>
            )}

            {skills.length > 0 && (
              <section className="space-y-1.5">
                <div className="text-caption font-medium text-[var(--text-secondary)]">
                  {t("botTemplateDetailsSkills")} ({skills.length})
                </div>
                <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] divide-y divide-[var(--border-hairline)] overflow-hidden">
                  {skills.map((skill, idx) => (
                    <TemplateNavRow
                      key={skill.name}
                      testId={`template-skill-${idx}`}
                      title={skill.name}
                      description={skill.description}
                      onClick={() =>
                        setPage({
                          kind: "content",
                          title: skill.name,
                          description: skill.description,
                          content: skill.content,
                          parent: "context",
                        })
                      }
                    />
                  ))}
                </div>
              </section>
            )}
          </div>
        )}

        {page.kind === "routines" && (
          <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] divide-y divide-[var(--border-hairline)] overflow-hidden">
            {routines.map((routine, idx) => (
              <TemplateNavRow
                key={routine.slug || `${idx}`}
                testId={`template-routine-${idx}`}
                title={routine.name || routine.slug}
                description={routine.description}
                onClick={() =>
                  setPage({
                    kind: "content",
                    title: routine.name || routine.slug,
                    description: routine.description,
                    content: routine.content,
                    parent: "routines",
                  })
                }
              />
            ))}
          </div>
        )}

        {page.kind === "integrations" && (
          <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] divide-y divide-[var(--border-hairline)] overflow-hidden">
            {plugins.map((plugin, idx) => (
              <div
                key={plugin.pluginId || `${idx}`}
                data-testid={`template-plugin-${idx}`}
                className="flex items-start gap-2.5 px-3 py-2.5"
              >
                <Plug
                  className="w-4 h-4 mt-0.5 shrink-0 text-[var(--text-secondary)]"
                  strokeWidth={1.75}
                />
                <div className="min-w-0 flex-1">
                  <div className="text-body-sm font-medium text-[var(--text-primary)] truncate">
                    {plugin.name || plugin.pluginId}
                  </div>
                  {plugin.description && (
                    <div className="text-caption text-[var(--text-secondary)] break-words">
                      {plugin.description}
                    </div>
                  )}
                </div>
              </div>
            ))}
          </div>
        )}

        {page.kind === "content" && (
          <div className="space-y-3">
            {page.description && (
              <section className="space-y-1">
                <div className="text-caption font-medium text-[var(--text-secondary)]">
                  {t("botTemplateDetailsDescription")}
                </div>
                <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm text-[var(--text-primary)] whitespace-pre-wrap break-words">
                  {page.description}
                </div>
              </section>
            )}
            <section className="space-y-1">
              <div className="text-caption font-medium text-[var(--text-secondary)]">
                {t("botTemplateDetailsContent")}
              </div>
              <div className="rounded-[var(--radius-md)] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] p-3 text-body-sm text-[var(--text-primary)] whitespace-pre-wrap break-words">
                {page.content}
              </div>
            </section>
          </div>
        )}

        {error && (
          <p role="alert" className="text-caption text-[var(--status-danger-fg)]">
            {error}
          </p>
        )}
      </div>
    </Modal>
  );
}

function TemplateNavRow({
  testId,
  title,
  description,
  onClick,
}: {
  testId?: string;
  title: string;
  description?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      data-testid={testId}
      onClick={onClick}
      className="flex w-full items-center gap-2.5 px-3 py-2.5 text-left transition-colors hover:bg-[var(--bg-surface-hover)] focus-visible:outline-none focus-visible:shadow-[var(--shadow-focus)]"
    >
      <span className="min-w-0 flex-1">
        <span className="block truncate text-body-sm font-medium text-[var(--text-primary)]">
          {title}
        </span>
        {description && (
          <span className="block truncate text-caption text-[var(--text-secondary)]">
            {description}
          </span>
        )}
      </span>
      <ChevronRight className="w-4 h-4 shrink-0 text-[var(--text-tertiary)]" strokeWidth={1.75} />
    </button>
  );
}
