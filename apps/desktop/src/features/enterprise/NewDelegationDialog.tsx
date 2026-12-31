import { useEffect, useRef, useState } from "react";
import { Button, Modal, Select, Textarea } from "../../components/ui";
import { colleagueSelectOptions } from "./ColleagueTag";
import { generateUuidV4 } from "../../lib/uuid-polyfill";
import type { EnterpriseClient } from "./client";
import { ErrorBar, FieldLabel, useLoad, type EntT } from "./shared";
import type { DelegationView } from "./types";

export interface NewDelegationDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  client: EnterpriseClient;
  t: EntT;
  paused: boolean;
  /** Pre-selected colleague (from the directory). */
  initialRecipientId?: string | null;
  onCreated: (delegation: DelegationView) => void;
}

export function NewDelegationDialog({
  open,
  onOpenChange,
  client,
  t,
  paused,
  initialRecipientId,
  onCreated,
}: NewDelegationDialogProps) {
  const directory = useLoad(() => client.delegationDirectory(), open, [client]);
  const [recipient, setRecipient] = useState("");
  const [instructions, setInstructions] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  // One idempotency key per opened dialog: a double click can never create two delegations.
  const idemKey = useRef(generateUuidV4());

  useEffect(() => {
    if (!open) return;
    idemKey.current = generateUuidV4();
    setRecipient(initialRecipientId ?? "");
    setInstructions("");
    setError(null);
  }, [open, initialRecipientId]);

  const members = (directory.data ?? []).filter((m) => m.delegatable);
  const member = members.find((m) => m.userId === recipient);
  const description = instructions.trim();
  const valid = Boolean(member && description);

  const submit = async () => {
    if (!member || !description || busy || paused) return;
    setBusy(true);
    setError(null);
    try {
      const firstLine = Array.from(description.split(/[\r\n]/, 1)[0].trim());
      const title = firstLine.length > 48 ? firstLine.slice(0, 47).join("") + "…" : firstLine.join("");
      const created = await client.createDelegation({
        recipientUserId: recipient,
        recipientMemberType: member.memberType,
        title,
        instructions: description,
        riskLevel: "medium",
        scopeCeiling: {
          allowedResources: [],
        },
        idempotencyKey: idemKey.current,
      });
      onCreated(created);
      onOpenChange(false);
    } catch (err) {
      setError(err);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      onOpenChange={onOpenChange}
      title={t("newDelegation")}
      description={t("newDelegationDesc")}
      size="md"
      footer={
        <>
          <Button variant="ghost" onClick={() => onOpenChange(false)}>
            {t("cancel")}
          </Button>
          <Button variant="primary" loading={busy} disabled={!valid || paused} onClick={() => void submit()}>
            {t("sendDelegation")}
          </Button>
        </>
      }
    >
      <div className="space-y-3">
        <ErrorBar error={directory.error} t={t} onRetry={directory.reload} />
        <div>
          <FieldLabel>{t("recipient")}</FieldLabel>
          <Select
            value={recipient}
            className={member ? "bs-colleague-select" : undefined}
            onValueChange={setRecipient}
            searchable
            placeholder={t("chooseColleague")}
            aria-label={t("recipient")}
            options={colleagueSelectOptions(members)}
          />
        </div>
        <Textarea
          label={t("delegationInstructions")}
          rows={4}
          required
          value={instructions}
          onChange={(e) => setInstructions(e.target.value)}
        />
        <ErrorBar error={error} t={t} />
      </div>
    </Modal>
  );
}
