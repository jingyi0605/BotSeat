import { useEffect, useRef, useState } from "react";
import { Button, Modal } from "../../components/ui";
import { translate, type AppMessageKey } from "../../i18n";
import type { WorkspaceApi } from "../../lib/api-client";
import type { Locale } from "../../lib/theme";
import type {
  ComputerNetworkPolicyMode,
  ComputerNetworkPolicyRule,
  ComputerNetworkPolicyView,
} from "../../lib/types";

function parsePortSpec(raw: string): { portStart: number; portEnd: number } | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed.includes("-")) {
    const parts = trimmed.split("-");
    if (parts.length !== 2) return null;
    const start = Number(parts[0].trim());
    const end = Number(parts[1].trim());
    if (
      !Number.isInteger(start) ||
      !Number.isInteger(end) ||
      start < 1 ||
      end > 65535 ||
      start > end
    ) {
      return null;
    }
    return { portStart: start, portEnd: end };
  }
  const single = Number(trimmed);
  if (!Number.isInteger(single) || single < 1 || single > 65535) return null;
  return { portStart: single, portEnd: single };
}

function formatPortRange(rule: ComputerNetworkPolicyRule): string {
  return rule.portStart === rule.portEnd
    ? String(rule.portStart)
    : `${rule.portStart}-${rule.portEnd}`;
}

function runtimeStatusLabel(
  view: ComputerNetworkPolicyView | null,
  t: (key: AppMessageKey) => string,
): string {
  if (!view) return t("settingsCloudLoading");
  const rt = view.runtime;
  if (!rt) return t("settingsCloudFirewallStatusUnavailable");
  switch (rt.state) {
    case "applied":
      return t("settingsCloudFirewallStatusApplied").replace(
        "{revision}",
        String(rt.appliedRevision ?? view.revision),
      );
    case "applying":
      return t("settingsCloudFirewallStatusApplying");
    case "pending":
      return t("settingsCloudFirewallStatusPending");
    case "error":
      return rt.error || t("settingsCloudFirewallStatusUnavailable");
    default:
      return t("settingsCloudFirewallStatusUnavailable");
  }
}

export function ComputerNetworkPolicyDialog({
  api,
  locale,
  open,
  onOpenChange,
  computerId,
  computerName,
}: {
  api: WorkspaceApi | null;
  locale: Locale;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  computerId?: string | null;
  computerName?: string | null;
}) {
  const t = (key: AppMessageKey) => translate(locale, key);

  const [view, setView] = useState<ComputerNetworkPolicyView | null>(null);
  const [mode, setMode] = useState<ComputerNetworkPolicyMode>("lan");
  const [rules, setRules] = useState<ComputerNetworkPolicyRule[]>([]);
  const [address, setAddress] = useState("");
  const [portSpec, setPortSpec] = useState("");
  const [label, setLabel] = useState("");
  const [editingIdx, setEditingIdx] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const viewRef = useRef<ComputerNetworkPolicyView | null>(null);
  const busyRef = useRef(false);
  const draftDirtyRef = useRef(false);

  const applyView = (next: ComputerNetworkPolicyView, syncDraft: boolean) => {
    viewRef.current = next;
    setView(next);
    if (syncDraft) {
      setMode(next.mode === "allowlist" ? "allowlist" : "lan");
      setRules(next.rules ?? []);
      draftDirtyRef.current = false;
    }
  };

  const refresh = async (forceSync = false) => {
    if (!api?.getComputerNetworkPolicy) return;
    if (busyRef.current && !forceSync) return;
    const next = await api.getComputerNetworkPolicy(computerId ?? undefined);
    const current = viewRef.current;
    if (current && next.revision < current.revision) return;
    if (forceSync || !draftDirtyRef.current || !current) {
      applyView(next, true);
      return;
    }
    const runtimeOnly: ComputerNetworkPolicyView = {
      ...current,
      runtime: next.runtime,
    };
    viewRef.current = runtimeOnly;
    setView(runtimeOnly);
  };

  useEffect(() => {
    if (!open) return;
    let active = true;
    viewRef.current = null;
    setView(null);
    setError(null);
    setEditingIdx(null);
    setAddress("");
    setPortSpec("");
    setLabel("");
    draftDirtyRef.current = false;
    void refresh(true).catch((err) => {
      if (active) setError((err as Error)?.message || String(err));
    });
    return () => {
      active = false;
    };
  }, [api, computerId, open]);

  useEffect(() => {
    if (!open || !view) return;
    const timer = window.setInterval(() => void refresh().catch(() => undefined), 3_000);
    return () => window.clearInterval(timer);
  }, [api, computerId, open, view?.revision]);

  const resetRuleForm = () => {
    setEditingIdx(null);
    setAddress("");
    setPortSpec("");
    setLabel("");
  };

  const handleUpsertRule = () => {
    const cleanCidr = address.trim();
    const parsedPort = parsePortSpec(portSpec);
    if (!cleanCidr || !parsedPort) {
      setError(t("settingsCloudFirewallAddrHint"));
      return;
    }
    const nextRule: ComputerNetworkPolicyRule = {
      cidr: cleanCidr,
      portStart: parsedPort.portStart,
      portEnd: parsedPort.portEnd,
      description: label.trim() || null,
    };
    const duplicate = rules.some(
      (r, idx) =>
        idx !== editingIdx &&
        r.cidr.toLowerCase() === nextRule.cidr.toLowerCase() &&
        r.portStart === nextRule.portStart &&
        r.portEnd === nextRule.portEnd,
    );
    if (duplicate) {
      setError("Duplicate address and port rule.");
      return;
    }
    draftDirtyRef.current = true;
    setRules((cur) =>
      editingIdx !== null
        ? cur.map((item, idx) => (idx === editingIdx ? nextRule : item))
        : [...cur, nextRule],
    );
    setError(null);
    resetRuleForm();
  };

  const handleApply = async () => {
    if (!api?.patchComputerNetworkPolicy || !view || busy) return;
    if (mode === "allowlist" && rules.length === 0) {
      setError(t("settingsCloudFirewallAllowlistDesc"));
      return;
    }
    busyRef.current = true;
    setBusy(true);
    setError(null);
    try {
      const next = await api.patchComputerNetworkPolicy({
        computerId: computerId ?? undefined,
        mode,
        rules,
        expectedRevision: view.revision,
      });
      applyView(next, true);
    } catch (err) {
      setError((err as Error)?.message || String(err));
      await refresh(true).catch(() => undefined);
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  };

  return (
    <Modal
      open={open}
      onOpenChange={(next) => {
        if (!busy) onOpenChange(next);
      }}
      title={
        computerName
          ? `${computerName} · ${t("settingsCloudFirewallDialogTitle")}`
          : t("settingsCloudFirewallDialogTitle")
      }
      description={t("settingsCloudFirewallDialogDesc")}
      maxWidthClass="max-w-[620px]"
      footer={
        <>
          <Button variant="secondary" size="sm" disabled={busy} onClick={() => onOpenChange(false)}>
            {t("close")}
          </Button>
          <Button
            variant="primary"
            size="sm"
            loading={busy}
            disabled={!view || busy}
            onClick={() => void handleApply()}
          >
            {t("settingsCloudFirewallApplyBtn")}
          </Button>
        </>
      }
    >
      <div className="grid gap-3.5">
        <label className="grid gap-1.5">
          <span className="text-[12px] text-[var(--text-secondary)]">
            {t("settingsCloudFirewallModeLabel")}
          </span>
          <select
            aria-label={t("settingsCloudFirewallModeLabel")}
            className="bs-settings-select w-full"
            disabled={busy}
            value={mode}
            onChange={(e) => {
              draftDirtyRef.current = true;
              setMode(e.target.value === "allowlist" ? "allowlist" : "lan");
            }}
          >
            <option value="lan">{t("settingsCloudFirewallLanMode")}</option>
            <option value="allowlist">{t("settingsCloudFirewallAllowlistMode")}</option>
          </select>
          <span className="text-[12px] leading-4 text-[var(--text-secondary)]">
            {mode === "allowlist"
              ? t("settingsCloudFirewallAllowlistDesc")
              : t("settingsCloudFirewallLanDesc")}
          </span>
        </label>

        <div className="rounded-[10px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-3 py-2.5 text-[12px] leading-5">
          <div className="flex items-center justify-between gap-3">
            <span className="text-[var(--text-primary)]">
              {t("settingsCloudFirewallStatusLabel")}
            </span>
            <span className="text-[var(--text-secondary)]">{runtimeStatusLabel(view, t)}</span>
          </div>
          <div className="mt-1 flex items-center justify-between gap-3 text-[var(--text-secondary)]">
            <span>{t("settingsCloudFirewallModelEndpoints")}</span>
            <span className="tabular-nums">{view?.runtime?.modelEndpointCount ?? "—"}</span>
          </div>
        </div>

        <div className="grid gap-2">
          <div className="flex items-center justify-between text-[12px]">
            <span className="text-[var(--text-secondary)]">
              {t("settingsCloudFirewallRulesTitle")}
            </span>
            <span className="tabular-nums text-[var(--text-tertiary)]">{rules.length}/128</span>
          </div>

          {rules.map((rule, idx) => (
            <div
              key={`${rule.cidr}:${rule.portStart}-${rule.portEnd}:${idx}`}
              className="flex items-center gap-2 rounded-[9px] border border-[var(--border-hairline)] bg-[var(--bg-surface-subtle)] px-2.5 py-2 text-[12px]"
            >
              <span className="min-w-0 flex-1 font-mono text-[var(--text-primary)]">
                {rule.cidr} TCP {formatPortRange(rule)}
                {rule.description ? (
                  <span className="ml-2 font-sans text-[var(--text-secondary)]">
                    {rule.description}
                  </span>
                ) : null}
              </span>
              <Button
                variant="secondary"
                size="xs"
                disabled={busy}
                onClick={() => {
                  setEditingIdx(idx);
                  setAddress(rule.cidr);
                  setPortSpec(formatPortRange(rule));
                  setLabel(rule.description ?? "");
                }}
              >
                {t("settingsEditBtn")}
              </Button>
              <Button
                variant="secondary"
                size="xs"
                disabled={busy}
                onClick={() => {
                  draftDirtyRef.current = true;
                  setRules((cur) => cur.filter((_, i) => i !== idx));
                  if (editingIdx === idx) resetRuleForm();
                }}
              >
                {t("settingsDeleteBtn")}
              </Button>
            </div>
          ))}

          <div className="grid grid-cols-[minmax(0,1fr)_148px] gap-2">
            <input
              aria-label="Private IP address or subnet"
              className="bs-settings-input font-mono"
              disabled={busy}
              placeholder={t("settingsCloudFirewallAddrPlaceholder")}
              value={address}
              onChange={(e) => setAddress(e.target.value)}
            />
            <input
              aria-label="TCP port or range"
              className="bs-settings-input font-mono"
              disabled={busy}
              placeholder={t("settingsCloudFirewallPortPlaceholder")}
              value={portSpec}
              onChange={(e) => setPortSpec(e.target.value)}
            />
          </div>
          <span className="text-[11px] leading-4 text-[var(--text-secondary)]">
            {t("settingsCloudFirewallAddrHint")}
          </span>

          <div className="flex items-center gap-2">
            <input
              aria-label="Rule label"
              className="bs-settings-input min-w-0 flex-1"
              disabled={busy}
              placeholder={t("settingsCloudFirewallLabelPlaceholder")}
              value={label}
              onChange={(e) => setLabel(e.target.value)}
            />
            <Button
              variant="secondary"
              size="xs"
              disabled={busy || !address.trim() || !portSpec.trim()}
              onClick={handleUpsertRule}
            >
              {editingIdx !== null
                ? t("settingsCloudFirewallUpdateRuleBtn")
                : t("settingsCloudFirewallAddRuleBtn")}
            </Button>
            {editingIdx !== null ? (
              <Button variant="ghost" size="xs" disabled={busy} onClick={resetRuleForm}>
                {t("cancel")}
              </Button>
            ) : null}
          </div>
        </div>

        {error ? (
          <p role="alert" className="text-[12px] text-[var(--status-danger-fg)]">
            {error}
          </p>
        ) : null}
      </div>
    </Modal>
  );
}
