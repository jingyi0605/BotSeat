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
  const [width, setWidth] = useState("1280");
  const [height, setHeight] = useState("800");
  const [busy, setBusy] = useState(false);
  const [saved, setSaved] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!api?.getComputerDisplay) return;
    let alive = true;
    api
      .getComputerDisplay()
      .then((d) => {
        if (!alive) return;
        setWidth(String(d.width));
        setHeight(String(d.height));
      })
      .catch((e) => {
        if (alive) setError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      alive = false;
    };
  }, [api]);

  const w = Number(width);
  const h = Number(height);
  const valid = validBoxDisplay(w, h);

  return (
    <SettingsRow
      stackControl
      title={t("settingsCloudBoxDisplayTitle")}
      description={
        <>
          {saved ? `${t("settingsCloudBoxDisplaySaved")} ` : ""}
          {t("settingsCloudBoxDisplayDesc")}
          {error ? (
            <span role="alert" className="block text-[var(--status-danger-fg)]">
              {error}
            </span>
          ) : null}
        </>
      }
      control={
        <form
          className="flex items-center gap-1.5"
          data-testid="box-display"
          onSubmit={(event) => {
            event.preventDefault();
            if (!api?.saveComputerDisplay || !valid) return;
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
            value={height}
            onChange={(e) => {
              setSaved(false);
              setHeight(e.target.value);
            }}
            className="bs-settings-input w-[76px] text-right"
          />
          <Button type="submit" variant="secondary" size="xs" loading={busy} disabled={!valid}>
            {t("settingsCloudBoxDisplaySaveBtn")}
          </Button>
        </form>
      }
    />
  );
}
