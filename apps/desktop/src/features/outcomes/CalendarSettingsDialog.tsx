import { useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { Settings, X } from "lucide-react";
import { CalendarSubscriptions } from "../../components/CalendarSubscriptions";
import { Button } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import { ExternalCalendarOverlayRow } from "./ExternalCalendarOverlayRow";

export function CalendarSettingsDialog(props: {
  api: WorkspaceApi;
  locale: Locale;
  disabled?: boolean;
}) {
  const [writing, setWriting] = useState(false);
  const [open, setOpen] = useState(false);
  const t = (k: AppMessageKey) => translate(props.locale, k);
  return (
    <Dialog.Root
      open={open}
      onOpenChange={(value) => {
        if (!writing) setOpen(value);
      }}
    >
      <Dialog.Trigger asChild>
        <Button variant="secondary" size="sm" leftIcon={<Settings size={15} />}>
          {t("calSettings")}
        </Button>
      </Dialog.Trigger>
      <Dialog.Portal>
        <Dialog.Overlay className="bs-dialog-overlay" />
        <Dialog.Content className="bs-dialog go-modal">
          <Dialog.Close disabled={writing} aria-label={t("close")} className="go-modal-close">
            <X size={16} aria-hidden />
          </Dialog.Close>
          <div className="go-modal-body">
            <Dialog.Title className="go-modal-title mb-2">{t("calSettings")}</Dialog.Title>
            <Dialog.Description className="text-body-sm text-[var(--text-secondary)] mb-4">
              {t("calSubtitle")}
            </Dialog.Description>
            {(props.api.listCalendarFeeds || props.api.listCalendarSyncAccounts) && (
              <CalendarSubscriptions {...props} onWriting={setWriting} />
            )}
            <ExternalCalendarOverlayRow {...props} />
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
