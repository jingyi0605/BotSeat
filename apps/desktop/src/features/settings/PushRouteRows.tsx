import { useCallback, useEffect, useState } from "react";
import { Button, Modal } from "../../components/ui";
import { translate, translateVars, type AppMessageKey } from "../../i18n";
import {
  BotSeatApiError,
  type NotificationRouteView,
  type OfficialPushTermsView,
  type WorkspaceApi,
} from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import { SettingsRow } from "./SettingsUi";

type PushApi = Pick<WorkspaceApi, "getNotificationRoute" | "getOfficialPushTerms" | "putNotificationRoute">;

function errorKey(error: unknown): AppMessageKey {
  if (error instanceof BotSeatApiError && error.code === "relay_unreachable") {
    return "pushRouteRelayUnreachable";
  }
  return "pushRouteActionFailed";
}

function describeRoute(route: NotificationRouteView, locale: Locale): string {
  const t = (key: AppMessageKey) => translate(locale, key);
  if (route.mode === "relay" && route.official) {
    const date = route.termsAcceptedAt
      ? new Date(route.termsAcceptedAt).toLocaleDateString(locale)
      : "-";
    return `${t("pushRouteOfficial")} ${translateVars(locale, "pushRouteOfficialTerms", {
      version: route.termsAcceptedVersion ?? "-",
      date,
    })}`;
  }
  if (route.mode === "relay") {
    return translateVars(locale, "pushRouteCustomRelay", { url: route.relayUrl ?? "" });
  }
  if (route.mode === "direct") return t("pushRouteDirect");
  return t("pushRouteLocalOnly");
}

export function PushRouteRows({ api, locale }: { api: PushApi | undefined; locale: Locale }) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [route, setRoute] = useState<NotificationRouteView | null>(null);
  const [loadFailed, setLoadFailed] = useState(false);
  const [message, setMessage] = useState<AppMessageKey | null>(null);
  const [busy, setBusy] = useState(false);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [confirmDisable, setConfirmDisable] = useState(false);
  const [terms, setTerms] = useState<OfficialPushTermsView | null>(null);
  const [termsError, setTermsError] = useState<AppMessageKey | null>(null);
  const [agreed, setAgreed] = useState(false);

  useEffect(() => {
    if (!api?.getNotificationRoute) return;
    let alive = true;
    api
      .getNotificationRoute()
      .then((next) => alive && setRoute(next))
      .catch(() => alive && setLoadFailed(true));
    return () => {
      alive = false;
    };
  }, [api]);

  const openDialog = useCallback(() => {
    setDialogOpen(true);
    setAgreed(false);
    setTerms(null);
    setTermsError(null);
    api
      ?.getOfficialPushTerms?.()
      .then(setTerms)
      .catch((error: unknown) => setTermsError(errorKey(error)));
  }, [api]);

  const submit = async (body: Parameters<NonNullable<PushApi["putNotificationRoute"]>>[0]) => {
    if (!api?.putNotificationRoute) return;
    setBusy(true);
    setMessage(null);
    try {
      setRoute(await api.putNotificationRoute(body));
      setDialogOpen(false);
      setConfirmDisable(false);
    } catch (error) {
      const key = errorKey(error);
      if (dialogOpen) setTermsError(key);
      else setMessage(key);
    } finally {
      setBusy(false);
    }
  };

  if (!api?.getNotificationRoute) return null;

  let description: string;
  let control: React.ReactNode = null;
  if (loadFailed) {
    description = t("pushRouteLoadFailed");
  } else if (!route) {
    description = t("pushRouteLoading");
  } else if (route.managedByEnterprise) {
    description = route.enterpriseRouteConfigured
      ? `${t("pushRouteManagedByEnterprise")} - ${describeRoute(route, locale)}`
      : t("pushRouteEnterpriseNotConfigured");
  } else {
    description = describeRoute(route, locale);
    if (!route.canManage) {
      description = `${description} ${t("pushRouteReadOnly")}`;
    } else if (route.mode === "relay" && route.official) {
      control = (
        <div className="flex items-center gap-2">
          {route.termsOutdated ? (
            <Button variant="primary" size="xs" onClick={openDialog}>
              {t("pushRouteReview")}
            </Button>
          ) : null}
          <Button variant="secondary" size="xs" onClick={() => setConfirmDisable(true)}>
            {t("pushRouteDisable")}
          </Button>
        </div>
      );
    } else if (route.mode === "local_only") {
      control = (
        <Button variant="primary" size="xs" onClick={openDialog}>
          {t("pushRouteEnable")}
        </Button>
      );
    }
  }

  const summary = terms ? (terms.summary[locale] ?? terms.summary["zh-CN"] ?? "") : "";

  return (
    <>
      <SettingsRow
        title={t("pushRouteTitle")}
        description={
          <span data-testid="push-route-description">
            {route?.termsOutdated ? <span role="alert">{t("pushRouteOutdated")} </span> : null}
            {description}
            {message ? <span role="alert"> {t(message)}</span> : null}
          </span>
        }
        control={control}
        stackControl
      />
      <Modal
        open={dialogOpen}
        onOpenChange={(open) => !busy && setDialogOpen(open)}
        title={t("pushRouteDialogTitle")}
        closeLabel={t("pushRouteCancel")}
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setDialogOpen(false)} disabled={busy}>
              {t("pushRouteCancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={!terms || !agreed || busy}
              onClick={() =>
                terms && void submit({ mode: "relay", acceptedTermsVersion: terms.version })
              }
            >
              {t("pushRouteConfirm")}
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-3 text-sm">
          {termsError ? <p role="alert">{t(termsError)}</p> : null}
          {!terms && !termsError ? <p>{t("pushRouteLoading")}</p> : null}
          {terms ? (
            <>
              <p className="whitespace-pre-wrap">{summary}</p>
              <div className="flex gap-3">
                <a href={terms.termsUrl} target="_blank" rel="noreferrer" className="underline">
                  {t("pushRouteTermsLink")}
                </a>
                <a href={terms.privacyUrl} target="_blank" rel="noreferrer" className="underline">
                  {t("pushRoutePrivacyLink")}
                </a>
              </div>
              <label className="flex items-center gap-2">
                <input
                  type="checkbox"
                  checked={agreed}
                  onChange={(event) => setAgreed(event.target.checked)}
                />
                {t("pushRouteAgree")}
              </label>
            </>
          ) : null}
        </div>
      </Modal>
      <Modal
        open={confirmDisable}
        onOpenChange={(open) => !busy && setConfirmDisable(open)}
        title={t("pushRouteDisable")}
        description={t("pushRouteDisableConfirm")}
        size="sm"
        closeLabel={t("pushRouteCancel")}
        footer={
          <>
            <Button variant="secondary" size="sm" onClick={() => setConfirmDisable(false)} disabled={busy}>
              {t("pushRouteCancel")}
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={busy}
              onClick={() => void submit({ mode: "local_only" })}
            >
              {t("pushRouteDisableConfirmBtn")}
            </Button>
          </>
        }
      />
    </>
  );
}
