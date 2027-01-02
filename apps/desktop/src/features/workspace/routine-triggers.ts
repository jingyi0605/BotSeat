import type { Locale } from "../../lib/theme";

export type RoutineEventSourceType =
  | "webhook"
  | "email"
  | "plugin"
  | "github"
  | "slack"
  | "linear"
  | "sentry"
  | "pagerduty"
  | "microsoftTeams";

export const ROUTINE_EVENT_SOURCE_TYPES: RoutineEventSourceType[] = [
  "webhook",
  "email",
  "plugin",
  "github",
  "slack",
  "linear",
  "sentry",
  "pagerduty",
  "microsoftTeams",
];

export const GITHUB_EVENT_OPTIONS = [
  "pr-opened",
  "pr-pushed",
  "pr-merged",
  "pr-closed",
  "review-requested",
  "review-approved",
  "review-changes-requested",
  "review-commented",
  "pr-comment",
  "inline-review-comment",
  "review-thread-resolved",
  "review-thread-unresolved",
  "issue-assigned",
  "ci-passed",
  "ci-failed",
] as const;

export const LINEAR_EVENT_CASES = ["issueCreated", "statusChanged", "endOfCycle"] as const;

export const SENTRY_EVENT_CASES = [
  "issueAny",
  "issueCreated",
  "issueResolved",
  "issueAssigned",
  "issueArchived",
  "issueUnresolved",
] as const;

export const PAGERDUTY_EVENT_CASES = [
  "incidentAny",
  "incidentTriggered",
  "incidentAcknowledged",
  "incidentResolved",
  "incidentEscalated",
] as const;

export const SLACK_MATCH_KINDS = ["message", "mention", "keyword", "reaction"] as const;

export interface EventTriggerDraft {
  sourceType: RoutineEventSourceType;
  // email
  emailInbox: string;
  emailFromText: string;
  emailRequireAuthPass: boolean;
  // plugin
  pluginKey: string;
  pluginAccountKey: string;
  pluginEventsText: string;
  pluginResourceIdsText: string;
  pluginActorsText: string;
  pluginAllMessages: boolean;
  // github
  githubRepo: string;
  githubEvents: string[];
  githubPr: string;
  githubCiBranch: string;
  githubAllowlistText: string;
  // slack
  slackChannel: string;
  slackMatchKind: (typeof SLACK_MATCH_KINDS)[number];
  slackKeyword: string;
  slackEmojiText: string;
  slackBySelf: boolean;
  // linear
  linearCase: (typeof LINEAR_EVENT_CASES)[number];
  linearTeamIdsText: string;
  linearProjectIdsText: string;
  linearStatusIdsText: string;
  linearCycleIdsText: string;
  // sentry
  sentryCase: (typeof SENTRY_EVENT_CASES)[number];
  sentryProjectIdsText: string;
  // pagerduty
  pagerdutyCase: (typeof PAGERDUTY_EVENT_CASES)[number];
  pagerdutyServiceIdsText: string;
  // microsoftTeams
  teamsTenantId: string;
  teamsTeamIdsText: string;
  teamsChannelIdsText: string;
  teamsMessageContains: string;
  teamsIsRegex: boolean;
  teamsBlockUnauth: boolean;
}

export function defaultEventTriggerDraft(): EventTriggerDraft {
  return {
    sourceType: "webhook",
    emailInbox: "",
    emailFromText: "",
    emailRequireAuthPass: true,
    pluginKey: "",
    pluginAccountKey: "",
    pluginEventsText: "",
    pluginResourceIdsText: "",
    pluginActorsText: "",
    pluginAllMessages: false,
    githubRepo: "",
    githubEvents: ["pr-opened", "review-requested"],
    githubPr: "",
    githubCiBranch: "",
    githubAllowlistText: "",
    slackChannel: "*",
    slackMatchKind: "mention",
    slackKeyword: "",
    slackEmojiText: "",
    slackBySelf: false,
    linearCase: "issueCreated",
    linearTeamIdsText: "",
    linearProjectIdsText: "",
    linearStatusIdsText: "",
    linearCycleIdsText: "",
    sentryCase: "issueCreated",
    sentryProjectIdsText: "",
    pagerdutyCase: "incidentTriggered",
    pagerdutyServiceIdsText: "",
    teamsTenantId: "",
    teamsTeamIdsText: "",
    teamsChannelIdsText: "",
    teamsMessageContains: "",
    teamsIsRegex: false,
    teamsBlockUnauth: false,
  };
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function strList(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === "string" && item.trim().length > 0)
    : [];
}

export function splitFilterList(raw: string): string[] {
  return raw
    .split(/[\r\n,]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/** Extract all non-cron event listener objects from a routine's `triggerConfig`. */
export function extractEventListeners(triggerConfig: unknown): Array<Record<string, unknown>> {
  if (Array.isArray(triggerConfig)) {
    return triggerConfig.flatMap(extractEventListeners);
  }
  const obj = asRecord(triggerConfig);
  if (!obj) return [];
  if (obj.type === "group") {
    const raw = Array.isArray(obj.listeners)
      ? obj.listeners
      : Array.isArray(obj.triggers)
        ? obj.triggers
        : [];
    return raw.flatMap(extractEventListeners);
  }
  if (typeof obj.type === "string" && obj.type !== "cron") {
    return [obj];
  }
  return [];
}

export function routineTriggerHasWebhook(triggerConfig: unknown): boolean {
  return extractEventListeners(triggerConfig).some((listener) => listener.type === "webhook");
}

export function parseEventTriggerDraft(triggerConfig: unknown): EventTriggerDraft {
  const base = defaultEventTriggerDraft();
  const listeners = extractEventListeners(triggerConfig);
  const primary = listeners[0];
  if (!primary) return base;

  const t = typeof primary.type === "string" ? primary.type : "webhook";
  if (t === "webhook") {
    return { ...base, sourceType: "webhook" };
  }
  if (t === "email") {
    return {
      ...base,
      sourceType: "email",
      emailInbox: typeof primary.inbox === "string" ? primary.inbox : "",
      emailFromText: strList(primary.from).join(", "),
      emailRequireAuthPass: primary.requireAuthPass !== false,
    };
  }
  if (t === "plugin") {
    return {
      ...base,
      sourceType: "plugin",
      pluginKey: typeof primary.plugin === "string" ? primary.plugin : "",
      pluginAccountKey: typeof primary.accountKey === "string" ? primary.accountKey : "",
      pluginEventsText: strList(primary.events).join(", "),
      pluginResourceIdsText: strList(primary.resourceIds).join(", "),
      pluginActorsText: strList(primary.actors).join(", "),
      pluginAllMessages: primary.allMessages === true,
    };
  }
  if (t === "github" || t === "origin") {
    return {
      ...base,
      sourceType: "github",
      githubRepo: typeof primary.repo === "string" ? primary.repo : "",
      githubEvents: strList(primary.events).length > 0 ? strList(primary.events) : base.githubEvents,
      githubPr: typeof primary.pr === "number" ? String(primary.pr) : "",
      githubCiBranch: typeof primary.ciBranch === "string" ? primary.ciBranch : "",
      githubAllowlistText: strList(primary.userAllowlist).join(", "),
    };
  }
  if (t === "slack") {
    const match = asRecord(primary.match);
    const kind =
      match &&
      typeof match.kind === "string" &&
      (SLACK_MATCH_KINDS as readonly string[]).includes(match.kind)
        ? (match.kind as EventTriggerDraft["slackMatchKind"])
        : "mention";
    return {
      ...base,
      sourceType: "slack",
      slackChannel: typeof primary.channel === "string" ? primary.channel : "*",
      slackMatchKind: kind,
      slackKeyword: typeof match?.keyword === "string" ? match.keyword : "",
      slackEmojiText: strList(match?.emoji).join(", "),
      slackBySelf: match?.bySelf === true,
    };
  }
  if (t === "linear") {
    const ev = asRecord(primary.event);
    const evCase =
      ev &&
      typeof ev.case === "string" &&
      (LINEAR_EVENT_CASES as readonly string[]).includes(ev.case)
        ? (ev.case as EventTriggerDraft["linearCase"])
        : "issueCreated";
    return {
      ...base,
      sourceType: "linear",
      linearCase: evCase,
      linearTeamIdsText: strList(primary.teamIds).join(", "),
      linearProjectIdsText: strList(primary.projectIds).join(", "),
      linearStatusIdsText: strList(ev?.statusIds).join(", "),
      linearCycleIdsText: strList(ev?.cycleIds).join(", "),
    };
  }
  if (t === "sentry") {
    const ev = asRecord(primary.event);
    const evCase =
      ev &&
      typeof ev.case === "string" &&
      (SENTRY_EVENT_CASES as readonly string[]).includes(ev.case)
        ? (ev.case as EventTriggerDraft["sentryCase"])
        : "issueCreated";
    return {
      ...base,
      sourceType: "sentry",
      sentryCase: evCase,
      sentryProjectIdsText: strList(primary.projectIds).join(", "),
    };
  }
  if (t === "pagerduty") {
    const ev = asRecord(primary.event);
    const evCase =
      ev &&
      typeof ev.case === "string" &&
      (PAGERDUTY_EVENT_CASES as readonly string[]).includes(ev.case)
        ? (ev.case as EventTriggerDraft["pagerdutyCase"])
        : "incidentTriggered";
    return {
      ...base,
      sourceType: "pagerduty",
      pagerdutyCase: evCase,
      pagerdutyServiceIdsText: strList(primary.serviceIds).join(", "),
    };
  }
  if (t === "microsoftTeams") {
    return {
      ...base,
      sourceType: "microsoftTeams",
      teamsTenantId: typeof primary.tenantId === "string" ? primary.tenantId : "",
      teamsTeamIdsText: strList(primary.teamIds).join(", "),
      teamsChannelIdsText: strList(primary.channelIds).join(", "),
      teamsMessageContains:
        typeof primary.messageContains === "string" ? primary.messageContains : "",
      teamsIsRegex: primary.messageContainsIsRegex === true,
      teamsBlockUnauth: primary.blockUnauthenticatedTeamsUsers === true,
    };
  }
  return base;
}

export function buildEventTriggerConfig(draft: EventTriggerDraft): Record<string, unknown> {
  switch (draft.sourceType) {
    case "webhook":
      return { type: "webhook" };
    case "email": {
      const from = splitFilterList(draft.emailFromText);
      return {
        type: "email",
        inbox: draft.emailInbox.trim().toLowerCase(),
        ...(from.length > 0 ? { from } : {}),
        requireAuthPass: draft.emailRequireAuthPass,
      };
    }
    case "plugin": {
      const events = splitFilterList(draft.pluginEventsText);
      const resourceIds = splitFilterList(draft.pluginResourceIdsText);
      const actors = splitFilterList(draft.pluginActorsText);
      const accountKey = draft.pluginAccountKey.trim();
      return {
        type: "plugin",
        plugin: draft.pluginKey.trim(),
        ...(accountKey ? { accountKey } : {}),
        ...(events.length > 0 ? { events } : {}),
        ...(draft.pluginAllMessages
          ? { allMessages: true }
          : {
              ...(resourceIds.length > 0 ? { resourceIds } : {}),
              ...(actors.length > 0 ? { actors } : {}),
            }),
      };
    }
    case "github": {
      const prNum = Number(draft.githubPr.trim());
      const allowlist = splitFilterList(draft.githubAllowlistText);
      const ciBranch = draft.githubCiBranch.trim();
      return {
        type: "github",
        repo: draft.githubRepo.trim(),
        events: draft.githubEvents.length > 0 ? draft.githubEvents : ["pr-opened"],
        ...(Number.isInteger(prNum) && prNum > 0 ? { pr: prNum } : {}),
        ...(ciBranch ? { ciBranch } : {}),
        ...(allowlist.length > 0 ? { userAllowlist: allowlist } : {}),
      };
    }
    case "slack": {
      const match: Record<string, unknown> = { kind: draft.slackMatchKind };
      if (draft.slackMatchKind === "keyword") {
        match.keyword = draft.slackKeyword.trim();
      } else if (draft.slackMatchKind === "reaction") {
        const emoji = splitFilterList(draft.slackEmojiText);
        if (emoji.length > 0) match.emoji = emoji;
        if (draft.slackBySelf) match.bySelf = true;
      }
      return {
        type: "slack",
        channel: draft.slackChannel.trim() || "*",
        match,
      };
    }
    case "linear": {
      const ev: Record<string, unknown> = { case: draft.linearCase };
      if (draft.linearCase === "statusChanged") {
        ev.statusIds = splitFilterList(draft.linearStatusIdsText);
      } else if (draft.linearCase === "endOfCycle") {
        ev.cycleIds = splitFilterList(draft.linearCycleIdsText);
      }
      return {
        type: "linear",
        event: ev,
        teamIds: splitFilterList(draft.linearTeamIdsText),
        projectIds: splitFilterList(draft.linearProjectIdsText),
      };
    }
    case "sentry":
      return {
        type: "sentry",
        event: { case: draft.sentryCase },
        projectIds: splitFilterList(draft.sentryProjectIdsText),
      };
    case "pagerduty":
      return {
        type: "pagerduty",
        event: { case: draft.pagerdutyCase },
        serviceIds: splitFilterList(draft.pagerdutyServiceIdsText),
      };
    case "microsoftTeams":
      return {
        type: "microsoftTeams",
        tenantId: draft.teamsTenantId.trim(),
        teamIds: splitFilterList(draft.teamsTeamIdsText),
        channelIds: splitFilterList(draft.teamsChannelIdsText),
        messageContains: draft.teamsMessageContains,
        messageContainsIsRegex: draft.teamsIsRegex,
        blockUnauthenticatedTeamsUsers: draft.teamsBlockUnauth,
      };
  }
}

/**
 * Build `triggerConfig` for a `cron` or `interval` routine when the user toggles
 * "also allow webhook trigger", preserving any non-webhook event listeners already attached.
 */
export function buildHybridScheduleTriggerConfig(
  scheduleKind: "cron" | "interval",
  cronExpressions: string[],
  existingTriggerConfig: unknown,
  attachWebhook: boolean,
): Record<string, unknown> {
  const existingNonWebhook = extractEventListeners(existingTriggerConfig).filter(
    (l) => l.type !== "webhook",
  );
  const listeners: Array<Record<string, unknown>> = [];
  if (scheduleKind === "cron") {
    for (const expr of cronExpressions) {
      listeners.push({ type: "cron", schedule: expr });
    }
  }
  listeners.push(...existingNonWebhook);
  if (attachWebhook) {
    listeners.push({ type: "webhook" });
  }
  if (attachWebhook || existingNonWebhook.length > 0) {
    return listeners.length === 1 ? listeners[0]! : { type: "group", listeners };
  }
  return {};
}

export function describeSingleEventListener(
  listener: Record<string, unknown>,
  locale: Locale,
): string {
  const zh = locale === "zh-CN";
  switch (listener.type) {
    case "webhook":
      return zh ? "Webhook 触发" : "Webhook trigger";
    case "email": {
      const inbox = typeof listener.inbox === "string" ? listener.inbox : "";
      const from = strList(listener.from);
      if (inbox && from.length > 0) {
        return zh
          ? `邮件触发 · ${inbox}（来自 ${from.slice(0, 2).join(", ")}${from.length > 2 ? "…" : ""}）`
          : `Email · ${inbox} from ${from.slice(0, 2).join(", ")}${from.length > 2 ? "…" : ""}`;
      }
      return inbox ? (zh ? `邮件触发 · ${inbox}` : `Email · ${inbox}`) : zh ? "邮件触发" : "Email trigger";
    }
    case "plugin": {
      const plugin = typeof listener.plugin === "string" ? listener.plugin : "";
      return plugin ? (zh ? `插件事件 · ${plugin}` : `Plugin · ${plugin}`) : zh ? "插件事件" : "Plugin event";
    }
    case "github":
    case "origin": {
      const repo = typeof listener.repo === "string" ? listener.repo : "";
      return repo ? `GitHub · ${repo}` : zh ? "GitHub 事件" : "GitHub event";
    }
    case "slack": {
      const ch = typeof listener.channel === "string" ? listener.channel : "*";
      return `Slack · ${ch}`;
    }
    case "linear":
      return zh ? "Linear 事件" : "Linear event";
    case "sentry":
      return zh ? "Sentry 事件" : "Sentry event";
    case "pagerduty":
      return zh ? "PagerDuty 事件" : "PagerDuty event";
    case "microsoftTeams":
      return zh ? "Microsoft Teams 消息" : "Microsoft Teams message";
    default:
      return zh ? "事件触发" : "Event trigger";
  }
}

export function describeRoutineEventSummary(
  triggerConfig: unknown,
  locale: Locale,
): string | null {
  const listeners = extractEventListeners(triggerConfig);
  if (listeners.length === 0) return null;
  return listeners.map((l) => describeSingleEventListener(l, locale)).join(" · ");
}
