import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ChevronLeft, RefreshCw, X } from "lucide-react";
import { Badge, Banner, Button, IconButton, Spinner, StatusDot, type BadgeTone } from "../../components/ui";
import { BotSeatApiError } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import { entTranslate, type EntKey } from "../../i18n/enterprise";
import { KnowledgeIntegrityError } from "./client";
import type { DelegationStatus, InstanceStatus } from "./types";

export type EntT = (key: EntKey, vars?: Record<string, string | number>) => string;

export function useEntT(locale: Locale): EntT {
  return useMemo(() => (key, vars) => entTranslate(locale, key, vars), [locale]);
}

export function InstanceStatusDot({ status, t }: { status: InstanceStatus; t: EntT }) {
  const label = t(status === "working" ? "instanceWorking" : status === "online" ? "instanceOnline" : "instanceOffline");
  return (
    <span className="inline-flex shrink-0 items-center p-0.5" role="img" aria-label={label} title={label}>
      <StatusDot
        tone={status === "working" ? "warning" : status === "online" ? "success" : "neutral"}
        pulse={status === "working"}
        className="size-2"
      />
    </span>
  );
}

/** Map an API/client failure to a user-facing message (server detail is kept for privacy/policy errors). */
export function errorText(err: unknown, t: EntT): string {
  if (err instanceof KnowledgeIntegrityError) return t("errKnowledgeSha");
  if (!(err instanceof BotSeatApiError)) {
    return err instanceof Error ? err.message : t("errGeneric");
  }
  const detail = err.message && err.message !== err.code ? ` (${err.message})` : "";
  switch (err.code) {
    case "enterprise_collab_disabled":
    case "enterprise_templates_disabled":
    case "enterprise_skills_disabled":
      return t("errSpaceUnsupported");
    case "outbound_privacy_violation":
      return `${t("errPrivacy")}${detail}`;
    case "delegation_late_receipt_rejected":
      return t("errStale");
    case "delegation_invalid_transition":
      return `${t("errInvalidTransition")}${detail}`;
    case "delegation_acceptance_forbidden":
      return t("errNotParty");
    case "guest_action_forbidden":
    case "guest_cannot_hold_seat":
      return t("errGuest");
    case "seat_not_authorized":
      return t("errSeatNotAuthorized");
    case "primary_bot_required":
      return t("errPrimaryBotRequired");
    case "project_archived":
      return t("errProjectArchived");
    case "project_access_forbidden":
      return t("errProjectAccessForbidden");
    case "pair_decision_required":
      return t("errPairDecisionRequired");
    case "mention_target_not_found":
      return t("errMentionTargetNotFound");
    case "admin_cannot_post":
      return t("errAdminCannotPost");
    case "enterprise_session_required":
      return t("errEnterpriseSessionRequired");
    case "enterprise_auto_accept_disabled":
      return t("errAutoAcceptDisabled");
    case "template_reauth_required":
      return `${t("errReauth")}${detail}`;
    case "template_sanitization_blocked":
      return t("errBlocked");
    case "enterprise_template_blocked":
      return `${t("errTemplateBlocked")}${detail}`;
    case "enterprise_skill_not_authorized":
      return t("errSkillDenied");
    case "enterprise_skill_sha256_mismatch":
      return t("errSkillSha");
    case "knowledge_file_sha256_mismatch":
      return t("errKnowledgeSha");
    case "project_storage_not_configured":
      return t("projectKnowledgeStorageNotConfigured");
    case "project_knowledge_too_large":
    case "file_too_large":
    case "payload_too_large":
      return t("errProjectKnowledgeTooLarge");
    case "project_storage_unavailable":
    case "storage_unavailable":
      return t("errProjectStorageUnavailable");
    case "project_knowledge_delete_forbidden":
      return t("errProjectKnowledgeDeleteForbidden");
    case "delivery_knowledge_forbidden":
      return t("errDeliveryKnowledgeForbidden");
    case "delivery_not_accepted":
      return t("errDeliveryNotAccepted");
    case "project_seat_not_found":
      return t("errProjectSeatNotFound");
    case "project_channel_not_linked":
      return t("errProjectChannelNotLinked");
    case "network_unreachable":
    case "hub_unreachable":
      return t("errHubUnreachable");
    default:
      if (err.status === 413) return t("errProjectKnowledgeTooLarge");
      if (err.status >= 500) return `${t("errHubUnreachable")}${detail}`;
      return err.message || t("errGeneric");
  }
}

export interface LoadState<T> {
  data: T | undefined;
  error: unknown;
  loading: boolean;
  reload: () => void;
  setData: (updater: (prev: T | undefined) => T | undefined) => void;
}

/**
 * Loads once when `enabled`, again whenever `deps` change or `reload()` is called.
 * Keeps the previously loaded data on failure so a Hub hiccup never blanks the list.
 * Background `deps` refreshes (e.g. SSE events / reconnects) run silently once initial
 * data is present; only initial load and explicit `reload()` show foreground `loading`.
 */
export function useLoad<T>(
  loader: () => Promise<T>,
  enabled: boolean,
  deps: readonly unknown[],
): LoadState<T> {
  const [data, setDataState] = useState<T | undefined>(undefined);
  const [error, setError] = useState<unknown>(null);
  const [loading, setLoading] = useState(false);
  const [tick, setTick] = useState(0);
  const generation = useRef(0);
  const hasLoadedRef = useRef(false);
  const manualReloadRef = useRef(false);
  const loaderRef = useRef(loader);
  loaderRef.current = loader;

  useEffect(() => {
    if (!enabled) return;
    const mine = ++generation.current;
    const foreground = !hasLoadedRef.current || manualReloadRef.current;
    manualReloadRef.current = false;
    if (foreground) {
      setLoading(true);
    }
    loaderRef.current()
      .then((value) => {
        if (generation.current !== mine) return;
        hasLoadedRef.current = true;
        setDataState(value);
        setError(null);
      })
      .catch((err: unknown) => {
        if (generation.current === mine) setError(err);
      })
      .finally(() => {
        if (generation.current === mine) setLoading(false);
      });
    return () => {
      generation.current += 1;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [enabled, tick, ...deps]);

  const reload = useCallback(() => {
    manualReloadRef.current = true;
    setTick((n) => n + 1);
  }, []);
  const setData = useCallback(
    (updater: (prev: T | undefined) => T | undefined) => setDataState((prev) => updater(prev)),
    [],
  );
  return { data, error, loading, reload, setData };
}

export function ErrorBar({
  error,
  t,
  onRetry,
}: {
  error: unknown;
  t: EntT;
  onRetry?: () => void;
}) {
  if (!error) return null;
  return (
    <Banner
      tone="danger"
      className="mb-3"
      role="alert"
      action={
        onRetry ? (
          <Button size="xs" variant="secondary" onClick={onRetry}>
            {t("retry")}
          </Button>
        ) : undefined
      }
    >
      {errorText(error, t)}
    </Banner>
  );
}

/** Provided by `EnterpriseCenterModal` so every panel header aligns its close button with its actions. */
export const EnterpriseModalCloseContext = createContext<(() => void) | null>(null);

export function PanelHeader({
  title,
  intro,
  loading,
  onRefresh,
  onBack,
  actions,
  showClose = true,
  t,
}: {
  title: string;
  intro?: string;
  loading?: boolean;
  onRefresh?: () => void;
  onBack?: () => void;
  actions?: ReactNode;
  showClose?: boolean;
  t: EntT;
}) {
  const onModalClose = useContext(EnterpriseModalCloseContext);
  const renderClose = showClose && Boolean(onModalClose);
  const hasRightTools = Boolean(onRefresh || actions || (loading && !onRefresh));

  return (
    <header
      className={
        renderClose
          ? "sticky top-0 z-10 mb-4 bg-[var(--bg-canvas-elevated)]/95 pt-6 pb-3 backdrop-blur-sm"
          : "mb-4"
      }
    >
      <div className="flex min-h-[30px] items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-1.5">
          {onBack ? (
            <IconButton label={t("back")} size="sm" onClick={onBack} className="-ml-1.5 shrink-0">
              <ChevronLeft strokeWidth={1.75} />
            </IconButton>
          ) : null}
          <h2 className="truncate font-[var(--bs-font-display)] text-[18px] font-semibold leading-6 tracking-[-0.018em] text-[var(--text-primary)]">
            {title}
          </h2>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {loading && !onRefresh ? <Spinner size={14} /> : null}
          {onRefresh ? (
            <IconButton label={t("refresh")} size="sm" onClick={onRefresh}>
              <RefreshCw
                strokeWidth={1.75}
                className={loading ? "animate-spin" : undefined}
              />
            </IconButton>
          ) : null}
          {actions}
          {renderClose && onModalClose ? (
            <>
              {hasRightTools ? (
                <span
                  aria-hidden="true"
                  className="mx-1 h-4 w-px shrink-0 bg-[var(--border-hairline)]"
                />
              ) : null}
              <IconButton label={t("closeCenter")} size="sm" pill onClick={onModalClose}>
                <X strokeWidth={1.75} />
              </IconButton>
            </>
          ) : null}
        </div>
      </div>
      {intro ? (
        <p className="mt-1.5 text-[12.5px] leading-5 text-[var(--text-secondary)]">{intro}</p>
      ) : null}
    </header>
  );
}

export function EmptyState({ children }: { children: ReactNode }) {
  return (
    <div className="rounded-xl border border-dashed border-[var(--border-subtle)] px-4 py-8 text-center text-[13px] text-[var(--text-secondary)]">
      {children}
    </div>
  );
}

const STATUS_TONE: Record<string, BadgeTone> = {
  pending_acceptance: "warning",
  accepted: "info",
  in_progress: "info",
  delivered: "accent",
  rework_requested: "warning",
  verified_accepted: "success",
  rejected: "danger",
  cancelled: "neutral",
  paused_policy: "warning",
  revoked_aborted: "danger",
};

export function statusKey(status: DelegationStatus): EntKey {
  const key = `status_${status}` as EntKey;
  return key;
}

export function StatusBadge({ status, t }: { status: DelegationStatus; t: EntT }) {
  const known = status in STATUS_TONE;
  return (
    <Badge tone={STATUS_TONE[status] ?? "neutral"} size="sm" data-status={status}>
      {known ? t(statusKey(status)) : status}
    </Badge>
  );
}

export function formatTime(iso: string | null | undefined, locale: Locale): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" });
}

/** Split a comma / newline separated field into trimmed non-empty items. */
export function splitList(raw: string): string[] {
  return raw
    .split(/[,\n，]/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/** A relative mount path must stay inside the bot workspace (mirrors the server's anti-traversal rule). */
export function isSafeRelPath(raw: string): boolean {
  const p = raw.trim();
  if (!p || p.startsWith("/") || p.startsWith("\\") || p.includes("\\") || p.includes(":")) return false;
  return !p.split("/").some((seg) => seg === ".." || seg === "");
}

export function FieldLabel({ children }: { children: ReactNode }) {
  return (
    <span className="mb-1 block text-[12px] font-medium text-[var(--text-secondary)]">{children}</span>
  );
}
