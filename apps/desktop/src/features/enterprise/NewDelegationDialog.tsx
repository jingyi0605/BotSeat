import { useEffect, useRef, useState } from "react";
import { Button, Input, Modal, Select, Textarea } from "../../components/ui";
import { generateUuidV4 } from "../../lib/uuid-polyfill";
import type { EnterpriseClient } from "./client";
import { ProjectPicker } from "./ProjectPicker";
import { ErrorBar, FieldLabel, splitList, useLoad, type EntT } from "./shared";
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
  const directory = useLoad(() => client.directory(), open, [client]);
  const [recipient, setRecipient] = useState("");
  const [title, setTitle] = useState("");
  const [instructions, setInstructions] = useState("");
  const [risk, setRisk] = useState<"low" | "medium" | "high">("medium");
  const [project, setProject] = useState("");
  const [resources, setResources] = useState("");
  const [depth, setDepth] = useState("3");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>(null);
  // One idempotency key per opened dialog: a double click can never create two delegations.
  const idemKey = useRef(generateUuidV4());

  useEffect(() => {
    if (!open) return;
    idemKey.current = generateUuidV4();
    setRecipient(initialRecipientId ?? "");
    setError(null);
  }, [open, initialRecipientId]);

  const members = (directory.data ?? []).filter((m) => m.delegatable);
  const valid = Boolean(recipient && title.trim() && instructions.trim());

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      const member = (directory.data ?? []).find((m) => m.userId === recipient);
      const depthNum = Math.max(0, Math.min(10, Number.parseInt(depth, 10) || 0));
      const created = await client.createDelegation({
        recipientUserId: recipient,
        ...(member ? { recipientMemberType: member.memberType } : {}),
        title: title.trim(),
        instructions: instructions.trim(),
        riskLevel: risk,
        scopeCeiling: {
          ...(project.trim() ? { projectId: project.trim() } : {}),
          allowedResources: splitList(resources),
          maxForwardDepth: depthNum,
        },
        idempotencyKey: idemKey.current,
      });
      onCreated(created);
      setTitle("");
      setInstructions("");
      setProject("");
      setResources("");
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
      size="lg"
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
      <div className="space-y-3 px-5 pb-2">
        <ErrorBar error={directory.error} t={t} onRetry={directory.reload} />
        <div>
          <FieldLabel>{t("recipient")}</FieldLabel>
          <Select
            value={recipient}
            onValueChange={setRecipient}
            searchable
            placeholder={t("chooseColleague")}
            aria-label={t("recipient")}
            options={members.map((m) => ({ value: m.userId, label: m.displayName, description: m.userId }))}
          />
        </div>
        <Input label={t("delegationTitle")} value={title} onChange={(e) => setTitle(e.target.value)} />
        <Textarea
          label={t("delegationInstructions")}
          rows={4}
          value={instructions}
          onChange={(e) => setInstructions(e.target.value)}
        />
        <div>
          <FieldLabel>{t("risk")}</FieldLabel>
          <Select
            value={risk}
            onValueChange={(v) => setRisk(v as "low" | "medium" | "high")}
            aria-label={t("risk")}
            options={[
              { value: "low", label: t("riskLow") },
              { value: "medium", label: t("riskMedium") },
              { value: "high", label: t("riskHigh") },
            ]}
          />
        </div>
        <p className="text-[12px] text-[var(--text-tertiary)]">{t("scopeCeilingHint")}</p>
        <ProjectPicker
          client={client}
          t={t}
          label={t("scopeProject")}
          value={project}
          onChange={setProject}
          allowEmpty
          disabled={paused}
        />
        <Input label={t("scopeResourcesHint")} value={resources} onChange={(e) => setResources(e.target.value)} />
        <Input
          label={t("maxForwardDepth")}
          type="number"
          min={0}
          max={10}
          value={depth}
          onChange={(e) => setDepth(e.target.value)}
        />
        <ErrorBar error={error} t={t} />
      </div>
    </Modal>
  );
}
