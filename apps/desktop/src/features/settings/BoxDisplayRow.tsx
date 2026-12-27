import { useEffect, useState } from "react";
import { Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import { SettingsRow } from "./SettingsUi";

const MIN_W = 640;
const MAX_W = 7680;
const MIN_H = 480;
const MAX_H = 4320;

export function validBoxDisplay(width: number, height: number): boolean {
  return (
    Number.isInteger(width) &&
    Number.isInteger(height) &&
    width >= MIN_W &&
    width <= MAX_W &&
    height >= MIN_H &&
    height <= MAX_H
  );
}

/** Box (virtual computer) desktop resolution (Spec 012.1 requirement 2). */
export function BoxDisplayRow({ api, locale }: { api: WorkspaceApi | null; locale: Locale }) {
  const t = (key: AppMessageKey) => translate(locale, key);
  const [width, setWidth] = useState("");
  const [height, setHeight] = useState("");
  // Never show a placeholder resolution as if it were the server value: saving stays disabled
  // until the current value has been read successfully.
  const [loadState, setLoadState] = useState<"loading" | "ready" | "error">(
    api?.getComputerDisplay ? "loading" : "ready",
  );
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);

  useEffect(() => {
    if (!api?.getComputerDisplay) return;
    let alive = true;
    setLoadState("loading");
    setLoadError(null);
    api
      .getComputerDisplay()
      .then((d) => {
        if (!alive) return;
        setWidth(String(d.width));
        setHeight(String(d.height));
        setLoadState("ready");
      })
      .catch((e) => {
        if (!alive) return;
        setLoadError(e instanceof Error ? e.message : String(e));
        setLoadState("error");
      });
    return () => {
      alive = false;
    };
  }, [api, reloadKey]);

  const w = Number(width);
  const h = Number(height);
  const valid = validBoxDisplay(w, h);
  const canEdit = loadState === "ready";

  return (
    <SettingsRow
      stackControl
      title={t("settingsCloudBoxDisplayTitle")}
      tip={t("settingsCloudBoxDisplayDesc")}
      description={
        loadState === "error" ? (
          <span
            role="alert"
            className="text-[var(--status-danger-fg)]"
            title={loadError ?? undefined}
          >
            {t("settingsBoxDisplayLoadFailed")}
          </span>
        ) : error ? (
          <span role="alert" className="text-[var(--status-danger-fg)]">
            {error}
          </span>
        ) : saved ? (
          t("settingsCloudBoxDisplaySaved")
        ) : undefined
      }
      control={
        <form
          className="flex items-center gap-1.5"
          data-testid="box-display"
          onSubmit={(event) => {
            event.preventDefault();
            if (!api?.saveComputerDisplay || !valid || !canEdit) return;
            setBusy(true);
            setError(null);
            api
              .saveComputerDisplay({ width: w, height: h })
              .then((d) => {
                setWidth(String(d.width));
                setHeight(String(d.height));
                setSaved(true);
              })
              .catch((e) => setError(e instanceof Error ? e.message : String(e)))
              .finally(() => setBusy(false));
          }}
        >
          <input
            aria-label={t("settingsBoxDisplayWidth")}
            type="number"
            min={MIN_W}
            max={MAX_W}
            required
            disabled={!canEdit}
            value={width}
            onChange={(e) => {
              setSaved(false);
              setWidth(e.target.value);
            }}
            className="bs-settings-input w-[76px] text-right"
          />
          <span aria-hidden className="text-[var(--text-tertiary)]">
            ×
          </span>
          <input
            aria-label={t("settingsBoxDisplayHeight")}
            type="number"
            min={MIN_H}
            max={MAX_H}
            required
            disabled={!canEdit}
            value={height}
            onChange={(e) => {
              setSaved(false);
              setHeight(e.target.value);
            }}
            className="bs-settings-input w-[76px] text-right"
          />
          {loadState === "error" ? (
            <Button
              type="button"
              variant="secondary"
              size="xs"
              onClick={() => setReloadKey((k) => k + 1)}
            >
              {t("settingsServerRetryBtn")}
            </Button>
          ) : (
            <Button
              type="submit"
              variant="secondary"
              size="xs"
              loading={busy}
              disabled={!valid || !canEdit}
            >
              {t("settingsCloudBoxDisplaySaveBtn")}
            </Button>
          )}
        </form>
      }
    />
  );
}
