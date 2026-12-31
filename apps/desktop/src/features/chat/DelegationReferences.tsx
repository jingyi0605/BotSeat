import { useEffect, useState, type ReactNode } from "react";
import { ClipboardList, X } from "lucide-react";
import { MarkdownTextDecorator } from "../../components/ui/MarkdownText";
import { translate } from "../../i18n";
import { entTranslate } from "../../i18n/enterprise";
import type { DraftColleague } from "../../lib/chat-drafts";
import type { Locale } from "../../lib/theme";
import { ColleagueTag } from "../enterprise/ColleagueTag";
import type { EnterpriseClient } from "../enterprise/client";
import { StatusBadge, useEntT } from "../enterprise/shared";
import type { DelegationView } from "../enterprise/types";

type Task = Pick<DelegationView, "id" | "title" | "status">;
export type Tag = { raw: string; person: DraftColleague } | { raw: string; taskId: string };

export type TaskIndex = ReadonlyMap<string, Task>;

// Match the application's generated follow-up prompts, including drafts saved
// in the other UI language. Bare IDs and manually typed names remain ordinary text.
const followUps = (["zh-CN", "en-US"] as const).map((locale) => {
  const [left, right] = entTranslate(locale, "chatTaskPrompt", { id: "\0" }).split("\0");
  const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(escape(left) + "([a-zA-Z0-9_-]+)" + escape(right), "g");
});

export function taskIds(text: string) {
  return followUps.flatMap((pattern) => Array.from(text.matchAll(pattern), (match) => match[1]));
}

export function referenceSpans(value: string, colleague?: DraftColleague) {
  const spans: { start: number; tag: Tag }[] = [];
  for (const pattern of followUps) {
    for (const match of value.matchAll(pattern)) {
      spans.push({ start: match.index, tag: { raw: match[0], taskId: match[1] } });
    }
  }
  if (colleague) {
    const raw = "#" + colleague.displayName;
    const start = value.indexOf(raw);
    if (start >= 0) spans.push({ start, tag: { raw, person: colleague } });
  }
  return spans.sort((a, b) => a.start - b.start);
}

// The composer, in-flight messages and transcript share one scoped lookup.
export function useDelegationTasks(client: EnterpriseClient | null, target: string | null, ids: string) {
  const [tasks, setTasks] = useState<{ target: string; client: EnterpriseClient; rows: TaskIndex }>();
  useEffect(() => {
    if (!target || !client || !ids) {
      setTasks(undefined);
      return;
    }
    const controller = new AbortController();
    void client.listDelegations(undefined, controller.signal).then((rows) => {
      if (!controller.signal.aborted) {
        setTasks({ target, client, rows: new Map(rows.map(({ id, title, status }) => [id, { id, title, status }])) });
      }
    }).catch(() => {
      // Keep references readable with their short ID while the instance is unavailable.
    });
    return () => controller.abort();
  }, [client, target, ids]);
  return tasks?.target === target && tasks.client === client ? tasks.rows : undefined;
}

interface ReferenceProps {
  locale: Locale;
  tasks?: TaskIndex;
}

export function InlineReference({ tag, locale, tasks, remove }: ReferenceProps & { tag: Tag; remove?: () => void }) {
  const t = useEntT(locale);
  if ("person" in tag) {
    return <ColleagueTag person={tag.person}
      remove={remove && { label: translate(locale, "mentionRemoveColleague"), onClick: remove }} />;
  }
  const task = tasks?.get(tag.taskId);
  return (
    <span className="bs-colleague-tag bs-inline-task" title={task?.title || tag.taskId}>
      <ClipboardList className="size-4 shrink-0" aria-hidden="true" />
      <span className="truncate font-medium">
        {task?.title || t("navDelegations") + " · #" + tag.taskId.slice(-8)}
      </span>
      {task && <StatusBadge status={task.status} t={t} />}
      {remove && <button type="button" className="bs-colleague-remove" aria-label={t("removeTaskTag")} onClick={remove}>
        <X className="size-3.5" aria-hidden="true" />
      </button>}
    </span>
  );
}

export function MessageReferences({ locale, person, tasks, children }: ReferenceProps & {
  person?: DraftColleague;
  children: ReactNode;
}) {
  const decorate = (text: string) => {
    const spans = referenceSpans(text, person);
    if (!spans.length) return text;
    const parts: ReactNode[] = [];
    let at = 0;
    for (const { start, tag } of spans) {
      if (start < at) continue;
      parts.push(text.slice(at, start), (
        <span key={start} className="bs-inline-tag">
          <InlineReference tag={tag} locale={locale} tasks={tasks} />
        </span>
      ));
      at = start + tag.raw.length;
    }
    parts.push(text.slice(at));
    return parts;
  };
  return <MarkdownTextDecorator.Provider value={decorate}>{children}</MarkdownTextDecorator.Provider>;
}
