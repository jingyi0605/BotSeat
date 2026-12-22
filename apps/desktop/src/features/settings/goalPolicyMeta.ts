import type { AppMessageKey } from "../../i18n";
import type { TaskPolicyValue } from "../../lib/types";

export type TaskPolicyGroupKey =
  | "schedule"
  | "activity"
  | "pluginWork"
  | "todo"
  | "inspection";

export interface TaskPolicyFieldSpec {
  key: string;
  group: TaskPolicyGroupKey;
  type: "integer" | "boolean" | "time" | "enum";
  titleKey: AppMessageKey;
  descKey: AppMessageKey;
  initial: TaskPolicyValue;
  min?: number;
  max?: number;
  unlimitedWhenUnset?: boolean;
  options?: ReadonlyArray<string>;
}

export const TASK_POLICY_FIELDS: ReadonlyArray<TaskPolicyFieldSpec> = [
  // Scheduling & deferral
  {
    key: "schedule.graceMinutes",
    group: "schedule",
    type: "integer",
    titleKey: "policyScheduleGraceMinutesTitle",
    descKey: "policyScheduleGraceMinutesDesc",
    initial: 15,
    min: 0,
    max: 1440,
  },
  {
    key: "schedule.deferMaxCount",
    group: "schedule",
    type: "integer",
    titleKey: "policyScheduleDeferMaxCountTitle",
    descKey: "policyScheduleDeferMaxCountDesc",
    initial: 3,
    min: 0,
    max: 50,
  },
  {
    key: "schedule.deferMaxDays",
    group: "schedule",
    type: "integer",
    titleKey: "policyScheduleDeferMaxDaysTitle",
    descKey: "policyScheduleDeferMaxDaysDesc",
    initial: 14,
    min: 1,
    max: 365,
  },

  // Activity view
  {
    key: "activity.recentCompletedHours",
    group: "activity",
    type: "integer",
    titleKey: "policyActivityRecentHoursTitle",
    descKey: "policyActivityRecentHoursDesc",
    initial: 24,
    min: 1,
    max: 720,
  },
  {
    key: "activity.checkOverdueMinutes",
    group: "activity",
    type: "integer",
    titleKey: "policyActivityCheckOverdueTitle",
    descKey: "policyActivityCheckOverdueDesc",
    initial: 15,
    min: 1,
    max: 1440,
  },
  {
    key: "activity.cardMaxItems",
    group: "activity",
    type: "integer",
    titleKey: "policyActivityCardMaxItemsTitle",
    descKey: "policyActivityCardMaxItemsDesc",
    initial: 12,
    min: 1,
    max: 100,
  },

  // DSH-WEB sessions (pluginWork)
  {
    key: "pluginWork.staleAfterMinutes",
    group: "pluginWork",
    type: "integer",
    titleKey: "policyPluginStaleMinutesTitle",
    descKey: "policyPluginStaleMinutesDesc",
    initial: 10,
    min: 1,
    max: 1440,
  },
  {
    key: "pluginWork.attentionSyncSeconds",
    group: "pluginWork",
    type: "integer",
    titleKey: "policyPluginAttentionSyncTitle",
    descKey: "policyPluginAttentionSyncDesc",
    initial: 30,
    min: 5,
    max: 3600,
  },
  {
    key: "pluginWork.readRefreshSeconds",
    group: "pluginWork",
    type: "integer",
    titleKey: "policyPluginReadRefreshTitle",
    descKey: "policyPluginReadRefreshDesc",
    initial: 60,
    min: 5,
    max: 3600,
  },
  {
    key: "pluginWork.completedReviewHours",
    group: "pluginWork",
    type: "integer",
    titleKey: "policyPluginReviewHoursTitle",
    descKey: "policyPluginReviewHoursDesc",
    initial: 24,
    min: 1,
    max: 720,
  },
  {
    key: "pluginWork.interruptedZone",
    group: "pluginWork",
    type: "enum",
    titleKey: "policyPluginInterruptedZoneTitle",
    descKey: "policyPluginInterruptedZoneDesc",
    initial: "review",
    options: ["action", "review", "hidden"],
  },
  {
    key: "pluginWork.botHandoffMinutes",
    group: "pluginWork",
    type: "integer",
    titleKey: "policyPluginBotHandoffTitle",
    descKey: "policyPluginBotHandoffDesc",
    initial: 5,
    min: 0,
    max: 120,
  },
  {
    key: "pluginWork.notifyEnabled",
    group: "pluginWork",
    type: "boolean",
    titleKey: "policyPluginNotifyEnabledTitle",
    descKey: "policyPluginNotifyEnabledDesc",
    initial: true,
  },
  {
    key: "pluginWork.notifyConfirmSeconds",
    group: "pluginWork",
    type: "integer",
    titleKey: "policyPluginNotifyConfirmTitle",
    descKey: "policyPluginNotifyConfirmDesc",
    initial: 45,
    min: 0,
    max: 600,
  },

  // To-dos
  {
    key: "todo.upcomingDays",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoUpcomingDaysTitle",
    descKey: "policyTodoUpcomingDaysDesc",
    initial: 7,
    min: 1,
    max: 90,
  },
  {
    key: "todo.suggestionTtlDays",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoSuggestionTtlTitle",
    descKey: "policyTodoSuggestionTtlDesc",
    initial: 14,
    min: 1,
    max: 365,
  },
  {
    key: "todo.restoreRetentionDays",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoRestoreRetentionTitle",
    descKey: "policyTodoRestoreRetentionDesc",
    initial: 30,
    min: 1,
    max: 365,
  },
  {
    key: "todo.maxPendingSuggestionsPerBot",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoMaxPendingBotTitle",
    descKey: "policyTodoMaxPendingBotDesc",
    initial: null,
    min: 1,
    max: 500,
    unlimitedWhenUnset: true,
  },
  {
    key: "todo.ownerRef.maxAgeHours",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoOwnerRefAgeTitle",
    descKey: "policyTodoOwnerRefAgeDesc",
    initial: 24,
    min: 1,
    max: 720,
  },
  {
    key: "todo.ownerRef.maxTodosPerMessage",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoOwnerRefMaxTitle",
    descKey: "policyTodoOwnerRefMaxDesc",
    initial: null,
    min: 1,
    max: 100,
    unlimitedWhenUnset: true,
  },
  {
    key: "todo.autoAccept.maxPerRulePerDay",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoAutoAcceptMaxTitle",
    descKey: "policyTodoAutoAcceptMaxDesc",
    initial: null,
    min: 1,
    max: 500,
    unlimitedWhenUnset: true,
  },
  {
    key: "todo.highUrgencyNotify",
    group: "todo",
    type: "boolean",
    titleKey: "policyTodoUrgentNotifyTitle",
    descKey: "policyTodoUrgentNotifyDesc",
    initial: false,
  },
  {
    key: "todo.digest.enabled",
    group: "todo",
    type: "boolean",
    titleKey: "policyTodoDigestEnabledTitle",
    descKey: "policyTodoDigestEnabledDesc",
    initial: true,
  },
  {
    key: "todo.digest.localTime",
    group: "todo",
    type: "time",
    titleKey: "policyTodoDigestTimeTitle",
    descKey: "policyTodoDigestTimeDesc",
    initial: "09:00",
  },
  {
    key: "todo.digest.maxTitles",
    group: "todo",
    type: "integer",
    titleKey: "policyTodoDigestMaxTitlesTitle",
    descKey: "policyTodoDigestMaxTitlesDesc",
    initial: 8,
    min: 1,
    max: 50,
  },

  // Active inspection
  {
    key: "inspection.enabled",
    group: "inspection",
    type: "boolean",
    titleKey: "policyInspectionEnabledTitle",
    descKey: "policyInspectionEnabledDesc",
    initial: true,
  },
  {
    key: "inspection.leadHours",
    group: "inspection",
    type: "integer",
    titleKey: "policyInspectionLeadHoursTitle",
    descKey: "policyInspectionLeadHoursDesc",
    initial: 24,
    min: 1,
    max: 168,
  },
];
