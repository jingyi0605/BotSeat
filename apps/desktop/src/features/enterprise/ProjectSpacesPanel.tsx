import { useEffect, useState } from "react";
import { Badge, Button, Card, Input } from "../../components/ui";
import type { BotSummary } from "../../lib/types";
import type { Locale } from "../../lib/theme";
import { generateUuidV4 } from "../../lib/uuid-polyfill";
import type { EnterpriseClient } from "./client";
import type { ProjectOperation, ProjectSeat, ProjectWorkspace } from "./types";
import { EmptyState, ErrorBar, PanelHeader, StatusBadge, formatTime, useLoad, type EntT } from "./shared";

interface Props {
  client: EnterpriseClient;
  t: EntT;
  locale: Locale;
  primary?: BotSummary;
  onOpenBot: (id: string) => void;
  paused: boolean;
  refreshSeq: number;
}

const operations: ProjectOperation[] = ["message", "assign", "receive", "deliver", "review"];
const toggle = <T,>(list: T[], item: T) => list.includes(item) ? list.filter((v) => v !== item) : [...list, item];
const selectStyle = "min-w-0 rounded-lg border border-[var(--border-default)] bg-transparent p-2 text-sm";
function localTime(value?: string) {
  if (!value) return "";
  const d = new Date(value);
  return new Date(d.valueOf() - d.getTimezoneOffset() * 60_000).toISOString().slice(0, 16);
}

export function ProjectSpacesPanel(props: Props) {
  const { client, refreshSeq, t } = props;
  const projects = useLoad(() => client.projects(), true, [client, refreshSeq]);
  const [selection, select] = useState("");
  const project = projects.data?.find((p) => p.projectId === selection) ?? projects.data?.[0];
  return (
    <div className="space-y-4 text-sm">
      <PanelHeader title={t("navProjects")} intro={t("projectIntro")} t={t}
        onRefresh={projects.reload} loading={projects.loading} />
      <ErrorBar error={projects.error} t={t} onRetry={projects.reload} />
      {project ? <>
        <select aria-label={t("navProjects")} className={selectStyle+" w-full"} value={project.projectId}
          onChange={(e) => select(e.target.value)}>
          {projects.data?.map((p) => <option key={p.projectId} value={p.projectId}>{p.name}</option>)}
        </select>
        <div className="select-text text-xs text-[var(--text-secondary)]">{t("projectId")} · {project.projectId}</div>
        <ProjectRoom key={project.projectId} {...props} project={project} reload={projects.reload}
          paused={props.paused || Boolean(projects.error)} />
      </> : !projects.loading && !projects.error ? <EmptyState>{t("projectNone")}</EmptyState> : null}
    </div>
  );
}

function ProjectRoom({ client, project, paused, t, locale, primary, onOpenBot, reload, refreshSeq }:
  Props & { project: ProjectWorkspace; reload: () => void }) {
  const id = project.projectId;
  const messages = useLoad(() => client.projectMessages(id), true, [client, project, refreshSeq]);
  useEffect(() => {
    if (paused) return;
    const timer = window.setInterval(messages.reload, 15000);
    return () => window.clearInterval(timer);
  }, [messages.reload, paused]);
  const mine = project.seats.find((s) => s.mine);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<unknown>();
  const [draft, setDraft] = useState("");
  const [target, setTarget] = useState("");
  const [feedback, setFeedback] = useState<Record<string, string>>({});
  const [requestId, setRequestId] = useState(generateUuidV4);
  const disabled = busy || paused || project.status !== "ACTIVE" || Boolean(messages.error);
  const write = async (fn: () => Promise<unknown>) => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try { await fn(); reload(); messages.reload(); } catch (e) { setError(e); } finally { setBusy(false); }
  };
  return <>
    <ErrorBar error={error ?? messages.error} t={t} onRetry={() => { setError(null); reload(); }} />
    {project.status === "ARCHIVED" && <Badge>{t("projectArchived")}</Badge>}
    {mine ? <Approval key={mine.seatId+":"+mine.version} seat={mine} seats={project.seats} t={t}
      disabled={disabled} primary={primary} open={onOpenBot}
      save={(scope) => void write(() => client.authorizeProject(id, mine.seatId, mine.version, scope, primary))} />
      : <EmptyState>{t("projectNoSeat")}</EmptyState>}
    <h3 className="font-semibold">{t("projectThread")}</h3>
    <div aria-live="polite" className="max-h-80 space-y-3 overflow-y-auto">
      {messages.data?.length === 0 && <EmptyState>{t("emptyMessages")}</EmptyState>}
      {messages.data?.map((m, index, all) => {
        const task = m.delegationId;
        const latest = task && !all.slice(index+1).some((next) => next.delegationId === task);
        return <Card key={m.messageId} className="space-y-2 p-3">
          <div className="flex items-center gap-2 text-xs text-[var(--text-secondary)]">
            {m.sender} · {formatTime(m.createdAt, locale)}
            {m.status && <StatusBadge status={m.status} t={t} />}
          </div>
          <p className="whitespace-pre-wrap break-words">{m.content}</p>
          {latest && m.summary && <p className="whitespace-pre-wrap break-words">{m.summary}</p>}
          {task && latest && m.canReview && m.version && <div className="flex flex-wrap gap-2">
            <Input aria-label={t("feedback")} value={feedback[task] ?? ""}
              onChange={(e) => setFeedback({...feedback, [task]:e.target.value})} />
            {(["accept","rework"] as const).map((decision) =>
              <Button key={decision} disabled={disabled || (decision === "rework" && !feedback[task]?.trim())}
                onClick={() => void write(() => client.reviewProjectTask(task, m.version!, decision, feedback[task] ?? ""))}>
                {t(decision==="accept" ? "acceptDelivery" : "requestRework")}
              </Button>)}
          </div>}
        </Card>;
      })}
    </div>
    <div className="flex flex-wrap items-center gap-2">
      <select className={selectStyle} aria-label={t("projectMention")} value={target}
        disabled={disabled} onChange={(e) => { setTarget(e.target.value); setRequestId(generateUuidV4()); }}>
        <option value="">{t("projectEveryone")}</option>
        {project.seats.filter((s) => s.mine && s.status === "AUTHORIZED" && s.scope?.operations?.includes("message")).map((s) =>
          <option key={s.seatId} value={s.seatId}>@{s.botName} · {s.displayName}</option>)}
      </select>
      <Input className="min-w-36 flex-1" value={draft} disabled={disabled} placeholder={t("projectMessage")}
        onChange={(e) => { setDraft(e.target.value); setRequestId(generateUuidV4()); }} />
      <Button variant="primary" disabled={disabled || !draft.trim()} onClick={() => void write(async () => {
        await client.publishProjectMessage(id, draft.trim(), requestId, target || undefined);
        setDraft(""); setRequestId(generateUuidV4());
      })}>{t("send")}</Button>
    </div>
  </>;
}

function Approval({ seat, seats, primary, disabled, t, save, open }: {
  seat: ProjectSeat; seats: ProjectSeat[]; primary?: BotSummary; disabled: boolean; t: EntT;
  save: (scope?: import("./types").ProjectScope) => void; open: (id:string) => void;
}) {
  const [purpose, setPurpose] = useState(seat.scope?.purpose ?? "");
  const [resources, setResources] = useState(seat.scope?.resources?.join(", ") ?? "");
  const [expiresAt, setExpiry] = useState(localTime(seat.scope?.expiresAt));
  const [peers, setPeers] = useState(seat.scope?.peers ?? []);
  const [ops, setOps] = useState(seat.scope?.operations ?? []);
  const labels = resources.split(/[,，]/).map((s) => s.trim()).filter(Boolean);
  const valid = primary?.ownershipEpoch && purpose.trim() && labels.length && peers.length && ops.length &&
    (!ops.includes("receive") || ops.includes("deliver")) && Date.parse(expiresAt) > Date.now();
  return <Card className="space-y-3 p-4">
    <div className="flex flex-wrap items-center gap-2">
      <strong>{t("projectPrimary")} · {primary?.name ?? seat.botName ?? "—"}</strong>
      <Badge tone={seat.status==="AUTHORIZED"?"success":"neutral"}>{t(`seat_${seat.status}`)}</Badge>
      {primary && <Button size="sm" variant="ghost" onClick={() => open(primary.id)}>{t("openBotChat")}</Button>}
    </div>
    <details open={seat.status!=="AUTHORIZED"}>
      <summary className="cursor-pointer font-medium">{t("projectScope")}</summary>
      <div className="mt-3 grid gap-3">
        <label>{t("projectPurpose")}<Input value={purpose} maxLength={256} onChange={(e)=>setPurpose(e.target.value)} /></label>
        <label>{t("projectResources")}<Input value={resources} onChange={(e)=>setResources(e.target.value)} /></label>
        <fieldset className="flex flex-wrap gap-3"><legend>{t("projectPeers")}</legend>
          {seats.filter((s)=>!s.mine).map((s)=><label key={s.seatId}>
            <input type="checkbox" checked={peers.includes(s.seatId)} onChange={()=>setPeers(toggle(peers,s.seatId))} /> {s.displayName} · {t(`seat_${s.status}`)}
          </label>)}
        </fieldset>
        <fieldset className="flex flex-wrap gap-3"><legend>{t("projectOps")}</legend>
          {operations.map((op)=><label key={op}>
            <input type="checkbox" checked={ops.includes(op)} onChange={()=>setOps(toggle(ops,op))} /> {t(`op_${op}`)}
          </label>)}
        </fieldset>
        <p className="text-xs text-[var(--text-secondary)]">{t("projectScopeHint")}</p>
        <label>{t("projectExpiration")}<Input type="datetime-local" value={expiresAt} onChange={(e)=>setExpiry(e.target.value)} /></label>
        <p className="text-xs text-[var(--text-secondary)]">{t("projectWarning")}</p>
        <div className="flex gap-2">
          <Button variant="primary" disabled={disabled || !valid} onClick={()=>save({
            purpose:purpose.trim(), peers, operations:ops, resources:labels, expiresAt:new Date(expiresAt).toISOString(),
          })}>{t("projectAuthorize")}</Button>
          {seat.status==="AUTHORIZED" && <Button variant="ghost" disabled={disabled} onClick={()=>save()}>{t("projectRevoke")}</Button>}
        </div>
      </div>
    </details>
  </Card>;
}
