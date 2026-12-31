import { useRef, useState } from "react";
import { Modal } from "../../components/ui";
import type { DelegationOption } from "./colleagueSearch";
import { DelegationCard, type DelegationCardProps } from "./DelegationCard";
import { ErrorBar, useLoad } from "./shared";

type Props = Pick<DelegationCardProps, "client" | "t" | "locale" | "bots" | "onChat"> & {
  selection: DelegationOption;
  onClose: () => void;
};

export function QuickDelegationDialog({ selection, client, t, locale, bots, onChat, onClose }: Props) {
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const [current, setCurrent] = useState(selection.delegation);
  const [stale, setStale] = useState(false);
  const refresh = useLoad(
    async () => {
      const fresh = (await client.listDelegations()).find((row) => row.id === current.id);
      if (!fresh) throw new Error(t("errStale"));
      return fresh;
    },
    stale,
    [client, current.id],
  );
  const row = stale && refresh.data ? refresh.data : current;
  return (
    <Modal
      open
      onOpenChange={(open) => { if (!open) onClose(); }}
      title={t("navDelegations") + " · " + t(row.direction)}
      closeLabel={t("close")}
      initialFocusRef={inputRef}
    >
      <ErrorBar error={refresh.error} t={t} onRetry={refresh.reload} />
      <DelegationCard
        key={row.id + ":" + row.status + ":" + row.acceptanceLockVersion}
        delegation={row}
        client={client}
        t={t}
        locale={locale}
        bots={bots}
        paused={stale && (!refresh.data || refresh.loading || Boolean(refresh.error))}
        quick={{ counterpart: selection.counterpart, inputRef }}
        onChat={onChat}
        onUpdated={(next) => {
          if (row.status === "pending_acceptance" && next.status === "accepted") {
            setCurrent(next);
            setStale(false);
          } else {
            onClose();
          }
        }}
        onStale={() => { if (stale) refresh.reload(); else setStale(true); }}
      />
    </Modal>
  );
}
