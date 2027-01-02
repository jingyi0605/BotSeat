import { outcomeRecord, resolveHumanAttention, reconcileHumanSummary, inboxDecision, approvalTarget, intendedRevision, isDetailSnapshot, type OutcomeWire, type OutcomeBrief, type RevisionEntry, type OutcomeThread, type InboxItem, type OutcomeCommand } from "./outcome-wire";
import { isHostedWebMode } from "./glass";
import { LIBRARY_SYSTEM_TAG_KEYS } from "./types";
import type {
  ActivityPanelOverview,
  ApiErrorPayload,
  AuthConfigResponse,
  AutomationWebhookPublicUrlCheck,
  AutomationWebhookPublicUrlView,
  AutomationWebhookSubscription,
  BotIdentityRevision,
  BotMemoryCreateInput,
  BotDream,
  BotDreamApplyMode,
  BotDreamOperation,
  BotDreamReviewInput,
  BotDreamReviewResult,
  BotMemoryCurationRunResult,
  BotMemoryCurationView,
  BotMemoryEntry,
  BotMemoryListResponse,
  BotMemoryMutationResult,
  BotMemorySnapshotDetail,
  BotMemorySnapshotSummary,
  BotMemoryUpdateInput,
  BotTaskDetailView,
  BotTaskView,
  BotTemplateCardState,
  BotTemplateMutationAction,
  BotTemplateMutationResult,
  BotTemplateRecipe,
  BrowserNetworkConfigView,
  BrowserNetworkEgressView,
  BrowserNetworkQualityView,
  CreateAutomationWebhookInput,
  CreateOrUpdateRoutineInput,
  CreateQuickTaskInput,
  CreateQuickTaskResult,
  CreateSideChatInput,
  CreateSideChatResult,
  DeleteSideChatResult,
  GroupCoordinationUpdateInput,
  GroupTasksSummaryView,
  MemorySnapshotChange,
  MemorySnapshotFact,
  PostBotTaskMessageResult,
  RoutineExecutionView,
  RoutineWebhookDetail,
  ShareBotTaskResult,
  SideChatView,
  StopBotTaskResult,
  UpdateAutomationWebhookInput,
  UpdateBotInput,
  CalendarFeedConfig,
  CalendarFeedRecord,
  PluginWorkRecord,
  CalendarSyncAccountRecord,
  ActivityLogOp,
  ActivityLogTask,
  ActivityLogTaskDetail,
  ActivityPendingApproval,
  ChannelActivityRun,
  ChatStopResult,
  ChannelDetailSnapshot,
  ChannelUnread,
  ChatInteractiveCard,
  ChatMessage,
  ClientBootstrapSnapshot,
  CloudComputerTelemetryItem,
  ComposerStorageConnection,
  ComposioAppSummary,
  ComposioInitiateResult,
  ComputerDisplayConfigView,
  ComputerDockerConfig,
  ComputerNetworkPolicyMode,
  ComputerNetworkPolicyRule,
  ComputerNetworkPolicyView,
  ComputerResourceLimitsView,
  ConnectedInferenceProvider,
  ConnectComposioInput,
  ConnectInferenceProviderInput,
  ConnectPipedreamInput,
  ConfigureConnectionRequest,
  CreateBotInput,
  CreateBotResult,
  ClearBotHistoryResult,
  DeleteBotResult,
  DshPairRequest,
  DshPairResult,
  ExecutionEnvironmentTestResult,
  ExecutionEnvironmentView,
  ExternalDraftCardState,
  ExternalDraftContent,
  FeatureSettingsView,
  ForwardLibraryItemResult,
  HostMachinePublicView,
  ImageCandidateModelView,
  ImageGenerationSettingsView,
  ImageGenerationTestResult,
  ImageModelRef,
  InferenceModelOption,
  InferenceProviderPreset,
  LocalInferenceEndpoint,
  ProviderAuthSession,
  InferenceSelection,
  InferenceSettingsView,
  InferenceTestResult,
  InstallOnlineAppInput,
  LibraryEntryView,
  LibraryItem,
  LibraryListParams,
  LibraryListResponse,
  LibraryNoteGenerateTodosResult,
  LibraryNoteMentionBotResult,
  LibraryNoteTodoDraft,
  LibraryOutcomeSearchItem,
  LibraryPreferencesView,
  LibraryRecentResponse,
  LibraryScopeCounts,
  LibrarySystemTagKey,
  LibraryTagFacetView,
  LoginResponse,
  ManagedCatalogConfigUpdate,
  ManagedCatalogConfigView,
  ManualPluginAuthRequest,
  ModelProviderItem,
  NotificationPreferencesView,
  OnlineDirectoryApp,
  OnlineDirectoryPage,
  OnlineDirectoryStats,
  OpenApiImportOptions,
  OutcomeAutoAcceptRuleView,
  OutcomeDecision,
  OutcomeRecord,
  PersonalTokenUsageDetailsView,
  PersonalUsagePeriod,
  PipedreamAppSummary,
  PipedreamConnectTokenResult,
  PluginCenterSnapshot,
  PluginCategoryId,
  PluginConnection,
  PluginConnectionConfiguration,
  PluginConnectionState,
  PluginConnectionStatusItem,
  PluginConnectorSummary,
  PluginDeviceLinkPollRequest,
  PluginDeviceLinkPollResult,
  SlackChromeConnectRequest,
  SlackChromeConnectResult,
  SlackChromeDiscoverResult,
  DingTalkActionInput,
  DingTalkStatus,
  PluginDeviceLinkState,
  PluginUsageTip,
  PluginInstallationRecord,
  PresentationPayload,
  PluginItem,
  PluginManagementSnapshot,
  ExternalCalendarItem,
  ExternalCalendarSummary,
  ExternalCalendarUnavailable,
  DeviceLocationFix,
  UserLocationStateView,
  PluginDraftView,
  PluginSourceView,
  PluginManifestSummary,
  PluginNotificationCategory,
  PluginNotificationMessageLevel,
  PluginMessagingBinding,
  PluginMessagingBindingView,
  PluginNotificationSubscription,
  PluginNotificationTestOutcome,
  UpsertPluginMessagingBindingRequest,
  PluginOAuthExchangeResult,
  PluginSetupField,
  PluginSetupFieldText,
  PluginSkillInput,
  PluginSkillSummary,
  PluginTestResult,
  PluginWebhookBaseUrlView,
  ReplyPreviewSnapshot,
  ReplyQuoteSnapshot,
  RoutineRecord,
  BotRoutine,
  BotSummary,
  SearchHit,
  SearchResponse,
  ServerRuntimeConfig,
  TaskConfiguration,
  BusyBotsView,
  ServerUpdateView,
  SettingsWorkspaceSnapshot,
  PluginOAuthCallbackRequest,
  StartPluginOAuthRequest,
  StartPluginOAuthResult,
  StorageBotAccessSnapshot,
  StorageCapabilities,
  StorageImportBatchResult,
  StorageImportRequestItem,
  StorageListResult,
  StoragePermission,
  StorageRoot,
  StorageScope,
  SystemActivityView,
  SidebarLayoutSaved,
  SidebarLayoutWrite,
  SystemVersionView,
  ToolApprovalPolicy,
  ToolCatalogMode,
  TranscriptionCheckResult,
  TranscriptionSettingsView,
  UploadedAssetMeta,
  UserFormFieldSpec,
  UserProfileView,
  UserTimeZoneView,
  ScreenVncTicket,
  ScreenTakeoverInput,
  ScreenTakeoverResult,
  VoiceCheckResultView,
  VoiceLocalModelAction,
  VoiceLocalModelItem,
  VoiceLocalModelsView,
  VoiceSessionCreateInput,
  VoiceSessionTicketView,
  VoiceSettingsFullView,
  WebProvidersFullView,
  WebToolKind,
  WebToolStrategy,
  WireProductEvent,
  WorkspaceProjectTokenUsageView,
  WorkspaceTokenUsageView,
} from "./types";
import { PLUGIN_CATEGORY_IDS } from "./types";

function asOptionalRecord(val: unknown): Record<string, unknown> | null {
  return val && typeof val === "object" && !Array.isArray(val)
    ? (val as Record<string, unknown>)
    : null;
}

/**
 * Rebuilds the quoted-message header from send-time metadata (`replyToMessageId` + optional
 * `replyPreview` snapshot). Without a snapshot the names stay empty and the view fills them in
 * from the loaded transcript.
 */
export function mapMetadataToReplyTo(
  meta: Record<string, unknown> | null,
): ChatMessage["replyTo"] {
  const rawId =
    typeof meta?.replyToMessageId === "string" && meta.replyToMessageId.trim().length > 0
      ? meta.replyToMessageId
      : typeof meta?.replyTo === "string" && meta.replyTo.trim().length > 0
        ? meta.replyTo
        : null;
  if (!rawId) return null;
  const snapshot =
    meta?.replyPreview && typeof meta.replyPreview === "object"
      ? (meta.replyPreview as Partial<ReplyQuoteSnapshot>)
      : null;
  return {
    id: rawId,
    senderName: typeof snapshot?.senderName === "string" ? snapshot.senderName : "",
    excerpt: typeof snapshot?.excerpt === "string" ? snapshot.excerpt : "",
  };
}

/**
 * Pure mapper from real server `channel_messages.metadata` to `PresentationPayload`
 * (Spec 016 Task 5.2). Only enabled for bot messages.
 */
export function mapMetadataToPresentation(
  meta: Record<string, unknown> | null,
  senderKind: ChatMessage["senderKind"],
): PresentationPayload | undefined {
  if (senderKind !== "bot" || !meta) return undefined;
  if (meta.type !== "presentation") return undefined;
  const pres = asOptionalRecord(meta.presentation);
  if (!pres || !Array.isArray(pres.blocks) || pres.blocks.length === 0) return undefined;
  return pres as unknown as PresentationPayload;
}

/**
 * Pure mapper from real server `channel_messages.metadata` to `ChatInteractiveCard`
 * (Spec 016 Task 6.1 & Spec 005.1 Stage 6). Strictly maps `question`, `user-form`, `secret`,
 * `external-draft`, `plugin-tool-write`, and `bot-template` (when a valid recipe is present)
 * for bot senders only; ignores `coordination-*`, unknown types, and user messages.
 */
export function mapMetadataToInteractiveCard(
  meta: Record<string, unknown> | null,
  messageId: string,
  senderKind: ChatMessage["senderKind"],
  senderBotId: string | null,
): ChatInteractiveCard | undefined {
  if (!meta) return undefined;
  const metaType =
    typeof meta.type === "string"
      ? meta.type
      : typeof meta.cardType === "string"
        ? meta.cardType
        : typeof meta.cardKind === "string"
          ? meta.cardKind
          : null;
  if (!metaType) return undefined;

  if (metaType === "outcome-card" && (senderKind === "bot" || senderKind === "system")) {
    const oc = asOptionalRecord(meta.outcomeCard);
    if (!oc) return undefined;
    return {
      kind: "outcome_card",
      cardId: messageId,
      outcomeId: typeof oc.outcomeId === "string" && oc.outcomeId.trim() ? oc.outcomeId : null,
      title: typeof oc.title === "string" ? oc.title : "",
      stage: typeof oc.stage === "string" && oc.stage.trim() ? oc.stage : "draft",
      summary: typeof oc.summary === "string" && oc.summary.trim() ? oc.summary : null,
      revision: typeof oc.revision === "number" && Number.isFinite(oc.revision) ? oc.revision : null,
      updatedAt: typeof oc.updatedAt === "string" ? oc.updatedAt : null,
    };
  }

  if (senderKind !== "bot") return undefined;

  if (metaType === "question" || metaType === "widget") {
    const widget = asOptionalRecord(meta.widget);
    if (!widget) return undefined;
    const prompt = typeof widget.prompt === "string" ? widget.prompt : "";
    let hasRichOptions = false;
    const optionItems: Array<{ label: string; value: string; description?: string }> = [];
    const options: string[] = [];
    if (Array.isArray(widget.options)) {
      for (const rawOpt of widget.options) {
        const obj = asOptionalRecord(rawOpt);
        if (obj) {
          hasRichOptions = true;
          const label =
            typeof obj.label === "string" && obj.label.trim()
              ? obj.label
              : typeof obj.value === "string"
                ? obj.value
                : "";
          const value =
            typeof obj.value === "string" && obj.value.trim() ? obj.value : label;
          if (!label && !value) continue;
          options.push(label);
          optionItems.push({
            label,
            value,
            ...(typeof obj.description === "string" && obj.description.trim()
              ? { description: obj.description }
              : {}),
          });
        } else {
          const text = String(rawOpt);
          options.push(text);
          optionItems.push({ label: text, value: text });
        }
      }
    }
    const multiSelect = Boolean(widget.multiSelect);
    const nonEmpty = (val: unknown): unknown => {
      if (val === undefined || val === null) return undefined;
      if (typeof val === "string") return val.trim().length > 0 ? val : undefined;
      if (Array.isArray(val)) return val.length > 0 ? val : undefined;
      return val;
    };
    const responded =
      nonEmpty(widget.respondedLabel) ??
      nonEmpty(meta.respondedLabel) ??
      nonEmpty(widget.respondedValue) ??
      nonEmpty(meta.respondedValue);
    const nonEmptyStr = (val: unknown): string | null =>
      typeof val === "string" && val.trim().length > 0 ? val.trim() : null;
    const dismissalReason =
      nonEmptyStr(widget.widgetDismissalReason) ??
      nonEmptyStr(meta.widgetDismissalReason) ??
      (widget.widgetDismissed === true || meta.widgetDismissed === true ? "dismissed" : null);
    const hasResponse = responded !== undefined;
    const status: "pending" | "answered" | "dismissed" = hasResponse
      ? "answered"
      : dismissalReason
        ? "dismissed"
        : "pending";
    const answer: string | string[] | undefined = !hasResponse
      ? undefined
      : Array.isArray(responded)
        ? responded.map((v) => String(v))
        : String(responded);
    return {
      kind: "question",
      cardId: messageId,
      prompt,
      options,
      ...(hasRichOptions ? { optionItems } : {}),
      ...(widget.allowCustom === true ? { allowCustom: true } : {}),
      multiSelect,
      status,
      answer,
      dismissalReason,
    };
  }

  if (metaType === "user-form") {
    const form = asOptionalRecord(meta.userForm) ?? asOptionalRecord(meta.form);
    if (!form || !Array.isArray(form.fields)) return undefined;
    const fields: UserFormFieldSpec[] = form.fields
      .filter((f): f is Record<string, unknown> => Boolean(asOptionalRecord(f)))
      .map((f, idx) => {
        const id = typeof f.id === "string" && f.id.trim() ? f.id : `field_${idx}`;
        const options = Array.isArray(f.options) ? f.options.map((o) => String(o)) : undefined;
        return {
          id,
          key: id,
          label: typeof f.label === "string" ? f.label : id,
          type: typeof f.type === "string" ? f.type : "text",
          required: Boolean(f.required),
          secret: Boolean(f.secret),
          options,
          value: "",
          placeholder: typeof f.placeholder === "string" ? f.placeholder : undefined,
        };
      });
    const receipt = asOptionalRecord(meta.userFormReceipt) ?? asOptionalRecord(meta.formReceipt);
    const submittedAt =
      typeof meta.userFormSubmittedAt === "string" ? meta.userFormSubmittedAt : null;
    let status: "pending" | "pending_host_fill" | "submitted" = "pending";
    if (receipt || submittedAt || meta.cardState === "submitted") {
      const receiptFields = Array.isArray(receipt?.fields) ? receipt.fields : [];
      const isPendingHostFill =
        receipt?.submitted === false ||
        receiptFields.some((rf) => {
          const r = asOptionalRecord(rf);
          return r?.status === "pending" || r?.diagnostic === "pending_host_fill";
        });
      status = isPendingHostFill ? "pending_host_fill" : "submitted";
    }
    return {
      kind: "user_form",
      cardId: messageId,
      title: typeof form.title === "string" ? form.title : "",
      instruction: typeof form.instruction === "string" ? form.instruction : undefined,
      reason: typeof form.reason === "string" ? form.reason : undefined,
      submitAfterFill: Boolean(form.submitAfterFill),
      fields,
      status,
      receipt,
    };
  }

  if (metaType === "secret" || metaType === "secret-request") {
    const req = asOptionalRecord(meta.secretRequest);
    if (!req) return undefined;
    const secretName =
      typeof req.name === "string" && req.name.trim() ? req.name : "SECRET_VALUE";
    const prompt =
      typeof req.prompt === "string"
        ? req.prompt
        : typeof req.description === "string"
          ? req.description
          : "";
    const receipt = asOptionalRecord(meta.secretReceipt);
    const provided = meta.secretProvided === true;
    const submitted = Boolean(receipt) || provided;
    const title =
      typeof req.title === "string"
        ? req.title
        : typeof req.label === "string"
          ? req.label
          : undefined;
    const fieldLabel =
      typeof req.fieldLabel === "string"
        ? req.fieldLabel
        : typeof req.label === "string"
          ? req.label
          : undefined;
    return {
      kind: "secret_input",
      cardId: messageId,
      secretName,
      botId: senderBotId,
      protected: true,
      title,
      hint: prompt,
      fieldLabel,
      status: submitted ? "submitted" : "pending",
      stored: receipt?.stored === true || provided,
    };
  }

  if (metaType === "computer-handoff") {
    const handoff = asOptionalRecord(meta.computerHandoff);
    if (!handoff) return undefined;
    const targetUrl =
      typeof handoff.url === "string" && handoff.url.trim()
        ? handoff.url
        : typeof handoff.targetUrl === "string" && handoff.targetUrl.trim()
          ? handoff.targetUrl
          : typeof handoff.domain === "string"
            ? handoff.domain
            : "";
    const reason = typeof handoff.reason === "string" ? handoff.reason : "";
    const title = typeof handoff.title === "string" ? handoff.title : "";
    const rawState =
      typeof meta.computerHandoffState === "string"
        ? meta.computerHandoffState
        : typeof handoff.state === "string"
          ? handoff.state
          : typeof meta.cardState === "string"
            ? meta.cardState
            : "";
    const status: "waiting_human" | "resumed" | "dismissed" =
      rawState === "dismissed" || rawState === "skipped"
        ? "dismissed"
        : rawState === "resumed" || rawState === "completed"
          ? "resumed"
          : "waiting_human";
    return {
      kind: "computer_handoff",
      cardId: messageId,
      title,
      targetUrl,
      reason,
      status,
    };
  }

  if (metaType === "external-draft") {
    const rawDraft = asOptionalRecord(meta.draft);
    const toList = Array.isArray(rawDraft?.to)
      ? rawDraft.to.map((v) => String(v))
      : typeof rawDraft?.to === "string"
        ? [rawDraft.to]
        : [];
    const draft: ExternalDraftContent = {
      ...(typeof rawDraft?.from === "string" ? { from: rawDraft.from } : {}),
      to: toList,
      ...(typeof rawDraft?.subject === "string" ? { subject: rawDraft.subject } : {}),
      body: typeof rawDraft?.body === "string" ? rawDraft.body : "",
    };
    const rawState = typeof meta.cardState === "string" ? meta.cardState : "pending";
    const validStates: ReadonlySet<string> = new Set([
      "pending",
      "sending",
      "sent",
      "failed",
      "unknown",
      "dismissed",
    ]);
    const cardState = (validStates.has(rawState) ? rawState : "pending") as ExternalDraftCardState;
    return {
      kind: "external_draft",
      cardId: messageId,
      approvalId: typeof meta.approvalId === "string" ? meta.approvalId : null,
      connectionId: typeof meta.connectionId === "string" ? meta.connectionId : null,
      cardState,
      draft,
      channelLabel: typeof meta.channelLabel === "string" ? meta.channelLabel : "",
      toolName: typeof meta.toolName === "string" ? meta.toolName : "",
      recipients: toList.join(", "),
      preview: draft.body,
      pausedSteps: 0,
      status: cardState,
    };
  }

  if (metaType === "imessage-send") {
    const rawIm = asOptionalRecord(meta.imessage);
    const rawState = typeof meta.cardState === "string" ? meta.cardState : "pending";
    const validStates: ReadonlySet<string> = new Set([
      "pending",
      "sending",
      "sent",
      "failed",
      "unknown",
      "dismissed",
    ]);
    const cardState = (validStates.has(rawState) ? rawState : "pending") as
      | "pending"
      | "sending"
      | "sent"
      | "failed"
      | "unknown"
      | "dismissed";
    const to = typeof rawIm?.to === "string" ? rawIm.to : null;
    const recipientName =
      typeof rawIm?.recipientName === "string" && rawIm.recipientName
        ? rawIm.recipientName
        : null;
    const recipientLabel =
      typeof rawIm?.recipientLabel === "string" && rawIm.recipientLabel
        ? rawIm.recipientLabel
        : recipientName ?? to ?? "";
    const rawAtts = Array.isArray(rawIm?.attachments) ? rawIm.attachments : [];
    const attachments = rawAtts
      .map((a) => asOptionalRecord(a))
      .filter((a): a is Record<string, unknown> => Boolean(a))
      .map((a) => ({
        assetId: typeof a.assetId === "string" ? a.assetId : "",
        fileName: typeof a.fileName === "string" ? a.fileName : "",
        byteSize: typeof a.byteSize === "number" ? a.byteSize : 0,
      }));
    return {
      kind: "imessage_send",
      cardId: messageId,
      approvalId: typeof meta.approvalId === "string" ? meta.approvalId : null,
      cardState,
      text: typeof rawIm?.text === "string" ? rawIm.text : "",
      to,
      chatId: typeof rawIm?.chatId === "string" ? rawIm.chatId : null,
      service: typeof rawIm?.service === "string" ? rawIm.service : null,
      recipientName,
      recipientLabel,
      machineId: typeof rawIm?.machineId === "string" ? rawIm.machineId : null,
      machineLabel:
        typeof rawIm?.machineLabel === "string" && rawIm.machineLabel
          ? rawIm.machineLabel
          : "Mac",
      allowable: rawIm?.allowable === true,
      attachments,
      allowedRecipient:
        typeof meta.allowedRecipient === "string" ? meta.allowedRecipient : null,
      sentUnder: meta.sentUnder === true,
      sendError: typeof meta.sendError === "string" ? meta.sendError : null,
    };
  }

  if (metaType === "routine-webhook-secret" || meta.cardKind === "routine_webhook_secret") {
    const rawState = typeof meta.cardState === "string" ? meta.cardState : "pending";
    const cardState =
      rawState === "consumed"
        ? "consumed"
        : rawState === "approved"
          ? "approved"
          : rawState === "rejected" || rawState === "denied"
            ? "rejected"
            : rawState === "expired"
              ? "expired"
              : "pending";
    return {
      kind: "routine_webhook_secret",
      cardId: messageId,
      approvalId: typeof meta.approvalId === "string" ? meta.approvalId : null,
      routineId: typeof meta.routineId === "string" ? meta.routineId : null,
      routineName: typeof meta.routineName === "string" ? meta.routineName : "",
      webhookId: typeof meta.webhookId === "string" ? meta.webhookId : null,
      sourceKind: typeof meta.sourceKind === "string" ? meta.sourceKind : null,
      callbackUrl: typeof meta.callbackUrl === "string" ? meta.callbackUrl : null,
      reason: typeof meta.reason === "string" ? meta.reason : "",
      cardState,
      expiresAt: typeof meta.expiresAt === "string" ? meta.expiresAt : null,
      consumedAt: typeof meta.consumedAt === "string" ? meta.consumedAt : null,
    };
  }

  if (metaType === "credential-read-approval" || meta.cardKind === "credential_read_approval") {
    const rawState = typeof meta.cardState === "string" ? meta.cardState : "pending";
    const cardState =
      rawState === "approved" || rawState === "consumed"
        ? "approved"
        : rawState === "rejected" || rawState === "denied"
          ? "rejected"
          : rawState === "expired"
            ? "expired"
            : "pending";
    const rawFields = Array.isArray(meta.fields)
      ? meta.fields.filter((f): f is string => typeof f === "string" && f.trim().length > 0)
      : [];
    const rawUris = Array.isArray(meta.itemUris)
      ? meta.itemUris.filter((u): u is string => typeof u === "string" && u.trim().length > 0)
      : [];
    return {
      kind: "credential_read_approval",
      cardId: messageId,
      approvalId: typeof meta.approvalId === "string" ? meta.approvalId : null,
      provider: typeof meta.provider === "string" ? meta.provider : "bitwarden",
      accountLabel: typeof meta.accountLabel === "string" ? meta.accountLabel : null,
      vaultAccount: typeof meta.vaultAccount === "string" ? meta.vaultAccount : null,
      vaultName: typeof meta.vaultName === "string" ? meta.vaultName : null,
      connectionId: typeof meta.connectionId === "string" ? meta.connectionId : null,
      itemId: typeof meta.itemId === "string" ? meta.itemId : null,
      vaultId: typeof meta.vaultId === "string" ? meta.vaultId : null,
      itemTitle: typeof meta.itemTitle === "string" ? meta.itemTitle : "",
      vaultItemTitle: typeof meta.vaultItemTitle === "string" ? meta.vaultItemTitle : null,
      itemUris: rawUris,
      targetHostname: typeof meta.targetHostname === "string" ? meta.targetHostname : "",
      fields: rawFields,
      cardState,
      grantMode:
        meta.grantMode === "temporary" || meta.grantMode === "permanent" || meta.grantMode === "once"
          ? meta.grantMode
          : meta.allowInRoutines === true
            ? "permanent"
            : undefined,
      allowInRoutines: meta.allowInRoutines === true,
      grantExpiresAt: typeof meta.grantExpiresAt === "string" ? meta.grantExpiresAt : null,
      routineGrantId: typeof meta.routineGrantId === "string" ? meta.routineGrantId : null,
    };
  }

  if (metaType === "plugin-tool-write") {
    const rawState = typeof meta.cardState === "string" ? meta.cardState : "pending";
    const cardState =
      rawState === "approved" ||
      rawState === "approved_once" ||
      rawState === "approved_always"
        ? "approved"
        : rawState === "rejected" || rawState === "denied"
          ? "rejected"
          : rawState === "failed"
            ? "failed"
            : "pending";
    const argsObj = asOptionalRecord(meta.arguments);
    const argsPreview =
      typeof meta.argumentsPreview === "string"
        ? meta.argumentsPreview
        : argsObj
          ? JSON.stringify(argsObj, null, 2)
          : null;
    const summaryText =
      typeof meta.storageSummary === "string"
        ? meta.storageSummary
        : typeof meta.summary === "string"
          ? meta.summary
          : null;
    return {
      kind: "plugin_tool_write",
      cardId: messageId,
      approvalId: typeof meta.approvalId === "string" ? meta.approvalId : null,
      connectionId: typeof meta.connectionId === "string" ? meta.connectionId : null,
      pluginKey: typeof meta.pluginKey === "string" ? meta.pluginKey : null,
      toolName: typeof meta.toolName === "string" ? meta.toolName : "",
      botId: typeof meta.botId === "string" ? meta.botId : senderBotId,
      storageSummary: summaryText,
      argumentsPreview: argsPreview,
      cardState,
      approvedAlways: rawState === "approved_always" || meta.alwaysAllow === true,
      approvedAlwaysScope:
        meta.alwaysAllowScope === "plugin"
          ? "plugin"
          : rawState === "approved_always" || meta.alwaysAllow === true
            ? "tool"
            : undefined,
      isStorageWrite:
        meta.isStorageWrite === true ||
        meta.approvalType === "storage_bot_write" ||
        (typeof meta.toolName === "string" && meta.toolName.startsWith("storage_")),
    };
  }

  if (metaType === "bot-template") {
    const templateObj = asOptionalRecord(meta.template);
    const rawRecipe =
      asOptionalRecord(meta.botTemplateRecipe) ??
      asOptionalRecord(templateObj?.recipe) ??
      asOptionalRecord(meta.recipe);
    const rawProfile = asOptionalRecord(rawRecipe?.profile);
    const name = typeof rawProfile?.name === "string" ? rawProfile.name.trim() : "";
    if (!rawRecipe || !rawProfile || !name) return undefined;

    const rawState = typeof meta.cardState === "string" ? meta.cardState.trim() : "published";
    const cardState: BotTemplateCardState =
      rawState === "draft" || rawState === "unpublished" ? rawState : "published";
    const rawVersion = templateObj?.version ?? meta.version;
    const version =
      typeof rawVersion === "number" && Number.isFinite(rawVersion) && rawVersion > 0
        ? Math.floor(rawVersion)
        : 1;
    const recipe: BotTemplateRecipe = {
      profile: {
        name,
        description: typeof rawProfile.description === "string" ? rawProfile.description : "",
        ...(typeof rawProfile.avatarColor === "string" && rawProfile.avatarColor.trim()
          ? { avatarColor: rawProfile.avatarColor.trim() }
          : {}),
        ...(typeof rawProfile.avatarShape === "string" && rawProfile.avatarShape.trim()
          ? { avatarShape: rawProfile.avatarShape.trim() }
          : {}),
      },
      memory: Array.isArray(rawRecipe.memory)
        ? rawRecipe.memory
            .filter((m): m is Record<string, unknown> => Boolean(asOptionalRecord(m)))
            .map((m) => ({
              ...(typeof m.kind === "string" ? { kind: m.kind } : {}),
              ...(typeof m.createdAt === "string" ? { createdAt: m.createdAt } : {}),
              content: typeof m.content === "string" ? m.content : "",
            }))
            .filter((m) => m.content.trim().length > 0)
        : [],
      skills: Array.isArray(rawRecipe.skills)
        ? rawRecipe.skills
            .filter((s): s is Record<string, unknown> => Boolean(asOptionalRecord(s)))
            .map((s) => ({
              name: typeof s.name === "string" ? s.name : "",
              ...(typeof s.description === "string" ? { description: s.description } : {}),
              content: typeof s.content === "string" ? s.content : "",
            }))
            .filter((s) => s.name.trim().length > 0)
        : [],
      routines: Array.isArray(rawRecipe.routines)
        ? rawRecipe.routines
            .filter((r): r is Record<string, unknown> => Boolean(asOptionalRecord(r)))
            .map((r) => ({
              slug: typeof r.slug === "string" ? r.slug : "",
              ...(typeof r.name === "string" ? { name: r.name } : {}),
              description: typeof r.description === "string" ? r.description : "",
              content: typeof r.content === "string" ? r.content : "",
            }))
            .filter((r) => r.slug.trim().length > 0 || (r.name?.trim().length ?? 0) > 0)
        : [],
      plugins: Array.isArray(rawRecipe.plugins)
        ? rawRecipe.plugins
            .filter((p): p is Record<string, unknown> => Boolean(asOptionalRecord(p)))
            .map((p) => ({
              pluginId: typeof p.pluginId === "string" ? p.pluginId : "",
              ...(typeof p.name === "string" ? { name: p.name } : {}),
              ...(typeof p.description === "string" ? { description: p.description } : {}),
            }))
            .filter((p) => p.pluginId.trim().length > 0 || (p.name?.trim().length ?? 0) > 0)
        : [],
      visibility: rawRecipe.visibility === "public" ? "public" : "team",
    };

    return {
      kind: "bot_template",
      cardId: messageId,
      cardState,
      version,
      digest: typeof templateObj?.digest === "string" ? templateObj.digest : null,
      shareUrl: typeof meta.shareUrl === "string" ? meta.shareUrl : null,
      outcomeText: typeof meta.outcomeText === "string" ? meta.outcomeText : null,
      recipe,
    };
  }

  return undefined;
}

/**
 * Enterprise client capabilities this desktop client implements. Declared on every
 * request so BotSeat Hub and enterprise employee instances pass the mandatory
 * capability gate (`426 enterprise_capability_missing`); personal servers ignore it.
 */
export const DESKTOP_CLIENT_CAPABILITIES = [
  "space_isolation_v1",
  "hide_model_settings_v1",
  "enterprise_disconnect_fail_closed_v1",
  "bot_ownership_guard_v1",
  "parallelTasksV1",
] as const;

export const CLIENT_CAPABILITIES_HEADER = "x-botseat-client-capabilities";
export const CLIENT_TYPE_HEADER = "x-botseat-client-type";

export function resolveDesktopOrWebClientType(): "desktop" | "web" {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window ? "desktop" : "web";
}

export interface EnterpriseWatermarkPolicy {
  enabled: boolean;
  textTemplate: string;
  opacity: number;
  angleDeg: number;
  fontSizePx: number;
  spacingPx: number;
  scope: "full_app" | "chat_and_files" | "remote_desktop_only" | string;
  includeMobile: boolean;
}

export interface EnterpriseEffectivePolicySnapshot {
  enterpriseId: string;
  memberId: string;
  contentEtag: string;
  policyRevision: number;
  catalogVersion: string;
  evaluatedAt: string;
  clientType?: string | null;
  watermark: EnterpriseWatermarkPolicy;
  fileTransfer: {
    allowFileDownload: boolean;
    allowFileUpload: boolean;
    allowFileShareInternal: boolean;
    allowFileShareExternal: boolean;
    maxDownloadSizeMb?: number | null;
    blockedExtensions: string[];
    allowClipboardCopy: boolean;
    allowClipboardPaste: boolean;
  };
  computerAccess?: {
    allowView: boolean;
    allowControl: boolean;
    allowTakeover: boolean;
    allowFrameCapture: boolean;
    allowVnc: boolean;
    allowHandoff: boolean;
  };
  notifications?: {
    allowMessagePreview: boolean;
  };
  privacy?: {
    allowLocationSubmission: boolean;
    allowLocationUseByBots: boolean;
  };
  voice?: {
    allowRealtime: boolean;
    allowGroupCalls: boolean;
    allowNoteTranscription: boolean;
  };
  hostBridge?: {
    enabled: boolean;
    allowEnrollment: boolean;
    allowShell: boolean;
    allowFileTransfer: boolean;
    allowBrowserEgress: boolean;
    allowCookieImport: boolean;
  };
  credentials?: {
    allowedGrantModes?: string[];
    allowPermanentGrants: boolean;
    allowRoutineUnattendedRead: boolean;
    maxTemporaryGrantHours?: number | null;
  };
  tools?: {
    allowLocalSkillImport?: boolean;
  };
  messaging?: {
    allowPersistentAlwaysAllow?: boolean;
  };
}

export class BotSeatApiError extends Error {
  readonly code: string;
  readonly status: number;
  readonly details?: unknown;

  constructor(payload: ApiErrorPayload) {
    super(payload.message);
    this.name = "BotSeatApiError";
    this.code = payload.code;
    this.status = payload.status;
    this.details = payload.details;
  }
}

export interface ApiClientOptions {
  baseUrl: string;
  getToken: () => string | null;
  onUnauthorized?: () => void;
  fetchImpl?: typeof fetch;
}

export interface DesktopJob {
  webApproval?: boolean;
  deviceName?: string;
  expiresAt?: number;
  engine: "python" | "libreoffice";
  script: string;
  fileName: string;
  inputs: Array<{ fileName: string; sha256: string; byteSize: number }>;
  state: "pending" | "approved" | "running" | "declined" | "failed" | "completed";
}

export interface DesktopDevice { id: string; name: string }
type DesktopJobAction = "auto" | "claim" | "start" | "decline" | "complete" | "fail" | "cancel" | "devices" | "approve" | "assigned";
type DesktopJobProof = string | { deviceId: string } | { runnerKey: string };
type DesktopJobResult = {
  sequence?: number;
  receipt?: string;
  job?: DesktopJob;
  devices?: DesktopDevice[];
  state?: DesktopJob["state"];
  expiresAt?: number;
};
type DesktopRunner = { key: string; name?: string; after?: number };

export interface AccountPreferences {
  accent: import("./theme").AccentColor;
  spaceName: string;
  streamBotReplies: boolean;
}

export interface EnterpriseInstanceProvisionTaskLog {
  at: string;
  level: string;
  stage: string;
  message: string;
}

export interface EnterpriseInstanceProvisionTask {
  taskId: string;
  taskType?: string;
  kind?: string;
  status: string;
  title: string;
  targetLabel?: string;
  stage: string;
  progressPercent: number;
  progressSummary: string;
  resultSummary?: string | null;
  errorMessage?: string | null;
  logs?: EnterpriseInstanceProvisionTaskLog[];
  startedAt?: string;
  updatedAt?: string;
}

export interface EnterpriseInstanceProvisionStatus {
  state: "READY" | "PROVISIONING" | "FAILED" | "UNASSIGNED" | string;
  bound: boolean;
  canAutoProvision: boolean;
  task?: EnterpriseInstanceProvisionTask | null;
  errorMessage?: string | null;
}

export interface WorkspaceApi {
  getAccountPreferences?(): Promise<AccountPreferences>;
  patchAccountPreferences?(patch: Partial<AccountPreferences>): Promise<AccountPreferences>;
  pendingDesktopJobs?(after?: number): Promise<{ cursor?: number; ids: string[] }>;
  desktopRunner?(runner: DesktopRunner): Promise<{ ids: string[]; assigned: string[] }>;
  desktopJob?(id: string, action: DesktopJobAction, receipt?: DesktopJobProof, bytes?: ArrayBuffer): Promise<DesktopJobResult>;
  getBaseUrl?(): string;
  /**
   * Generic authenticated JSON request. Used by the enterprise collaboration center
   * (Spec 011.1); absent on the demo adapter, which therefore never reaches `/api/enterprise/*`.
   */
  requestJson?<T = unknown>(path: string, init?: RequestInit): Promise<T>;
  /** Generic authenticated request returning the raw `Response` (multipart upload / binary download). */
  requestRaw?(path: string, init?: RequestInit): Promise<Response>;
  /** Fetch the member's unified CVAD/GPO effective policy snapshot from Hub (`Spec 017`). */
  getEffectiveEnterprisePolicy?(
    etag?: string,
  ): Promise<
    | { notModified: true }
    | { notModified: false; etag?: string; policy: EnterpriseEffectivePolicySnapshot }
    | null
  >;
  /** Current bearer/session token used by the HTTP transport, if any. */
  getAuthToken?(): string | null;
  // Spec 004 core endpoints
  getAuthConfig(): Promise<AuthConfigResponse>;
  getAuthSession?(): Promise<import("./types").AuthSessionResponse | null>;
  getEnterpriseInstanceProvisionStatus?(
    autoStart?: boolean,
  ): Promise<EnterpriseInstanceProvisionStatus | null>;
  login(username: string, password: string, action?: "login" | "setup", setupCode?: string): Promise<LoginResponse>;
  signOut(): Promise<void>;
  getClientBootstrap(): Promise<ClientBootstrapSnapshot>;
  getChannelUnread?(): Promise<Record<string, ChannelUnread> | undefined>;
  markChannelRead?(
    channelId: string,
    throughSequence: string,
    throughNotificationSequence: string,
  ): Promise<void>;
  getActivityPanel(): Promise<ActivityPanelOverview>;
  /** Recent runs (tasks) of one bot for the activity log. */
  getBotActivityTasks?(botId: string): Promise<ActivityLogTask[]>;
  /** Ordered steps (tool calls) of one run. */
  getActivityTaskDetail?(taskId: string): Promise<ActivityLogTaskDetail>;
  /** Pending approval items for one bot (including `imessage_send`). */
  getBotPendingApprovals?(botId: string): Promise<ActivityPendingApproval[]>;
  /** Approve or reject an Activity Panel approval item. */
  decideActivityApproval?(
    approvalId: string,
    action: "approve" | "reject",
  ): Promise<{ id: string; status: string; kind?: string }>;
  search(query: string): Promise<SearchResponse>;
  pollEvents(after: string, waitMs?: number, signal?: AbortSignal): Promise<WireProductEvent[]>;

  // Spec 005 Chat & Multi-Bot Relay endpoints
  getChannelDetail(channelId: string): Promise<ChannelDetailSnapshot>;
  createGroup?(name: string, memberBotIds: string[]): Promise<string>;
  getGroupActivityTasks?(channelId: string): Promise<ActivityLogTask[]>;
  listGroupRoutines?(channelId: string): Promise<BotRoutine[]>;
  listGroupLibrary?(channelId: string): Promise<LibraryItem[]>;
  getGroupMemberBotIds?(channelId: string, signal?: AbortSignal): Promise<string[]>;
  /** Live bot activity (thinking / tool captions) for a channel. */
  getChannelActivity?(channelId: string): Promise<ChannelActivityRun[]>;
  getReplyPreview?(
    channelId: string,
    after?: number,
    timeoutMs?: number,
    signal?: AbortSignal,
  ): Promise<ReplyPreviewSnapshot>;
  sendChannelMessage(
    channelId: string,
    content: string,
    replyToId?: string | null,
    options?: {
      clientId?: string;
      attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>;
      replyPreview?: ReplyQuoteSnapshot | null;
      delegationRecipientId?: string;
    },
  ): Promise<ChatMessage>;
  toggleMessageReaction?(messageId: string, emoji: string): Promise<ChatMessage>;
  uploadAsset(
    fileName: string,
    mimeType: string,
    bytes: Uint8Array,
  ): Promise<UploadedAssetMeta>;
  saveHtmlToLibrary?(
    fileName: string,
    html: string,
  ): Promise<{ sha256: string; fileName: string }>;
  downloadAsset(sha256OrUrl: string, options?: { refresh?: boolean }): Promise<Uint8Array>;
  transcribeAudio(
    audioBytes: Uint8Array,
    mimeType: string,
    signal?: AbortSignal,
  ): Promise<{ text: string }>;
  cancelRun(runId: string): Promise<ChatStopResult>;
  stopChannelRound(channelId: string, expectedRunIds: string[]): Promise<ChatStopResult>;
  stopChannelBranch(channelId: string, branchId: string): Promise<void>;
  answerQuestion(
    channelId: string,
    messageId: string,
    value: string | string[],
  ): Promise<ChannelDetailSnapshot>;
  dismissQuestion(channelId: string, messageId: string): Promise<ChannelDetailSnapshot>;
  submitUserForm(
    channelId: string,
    messageId: string,
    values: Record<string, unknown>,
    driverReceipt?: unknown,
  ): Promise<ChannelDetailSnapshot>;
  actOnExternalDraft(
    channelId: string,
    messageId: string,
    action: "save" | "send" | "cancel" | "refresh" | "approval",
    draft?: ExternalDraftContent,
  ): Promise<{ detail: ChannelDetailSnapshot; cardState?: ExternalDraftCardState }>;
  actOnIMessageSend?(
    channelId: string,
    messageId: string,
    action: "send" | "allow" | "cancel" | "refresh",
  ): Promise<{ detail: ChannelDetailSnapshot; cardState?: string; sendError?: string | null }>;
  actOnComputerHandoff?(
    channelId: string,
    messageId: string,
    botId: string,
    action: "takeover" | "complete" | "skip",
  ): Promise<ChannelDetailSnapshot>;
  getMachineMessagesSettings?(machineId: string): Promise<import("./types").MachineMessagesSettingsView>;
  updateMachineMessagesSettings?(
    machineId: string,
    patch: { sendWithoutAsking?: boolean; removeRecipient?: string },
  ): Promise<import("./types").MachineMessagesSettingsView>;
  submitChannelSecret(
    channelId: string,
    messageId: string,
    payload: { name: string; value: string; botId?: string | null; protected?: boolean },
  ): Promise<ChannelDetailSnapshot>;
  mutateSharedTemplate?(
    messageId: string,
    action: BotTemplateMutationAction,
    clientId?: string,
  ): Promise<BotTemplateMutationResult>;
  getSharedTemplateRecipe?(messageId: string): Promise<BotTemplateRecipe>;

  // Spec 006 Outcomes & Decision Inbox endpoints
  listOutcomes(): Promise<OutcomeRecord[]>;
  getOutcome?(id: string): Promise<OutcomeRecord>;
  getOutcomeBrief?(id: string): Promise<OutcomeBrief>;
  getOutcomeRevisions?(id: string): Promise<RevisionEntry[]>;
  getOutcomeHistory?(item: OutcomeRecord): Promise<Pick<OutcomeThread, "plannerTurns">>;
  writeOutcome?(item: OutcomeWire, command: OutcomeCommand): Promise<OutcomeRecord>;
  listOutcomeInbox?(): Promise<InboxItem[]>;
  createOutcomeIntake(
    intent: string,
    ownerBotName: string,
    attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>,
    options?: {
      botId?: string | null;
      botSpecified?: boolean;
      clientRequestId?: string;
      kind?: "auto" | "standard" | "todo";
    },
  ): Promise<OutcomeRecord>;
  approveOutcomeContract(outcomeId: string, item?: OutcomeRecord, confirmationText?: string): Promise<OutcomeRecord>;
  updateOutcomeDueDate(outcomeId: string, dueDate: string): Promise<OutcomeRecord>;
  toggleOutcomeAutoAccept?(outcomeId: string, enabled: boolean): Promise<OutcomeRecord>;
  updateHumanAction(
    outcomeId: string,
    workItemId: string,
    action: "start" | "pause" | "complete",
    receipt?: string,
    contractVersion?: number,
  ): Promise<OutcomeRecord>;
  decideHumanReceipt?(outcomeId:string,workItemId:string,receiptId:string,decision:"accept"|"reject"):Promise<OutcomeRecord>;
  preApproveEvidence?(outcomeId: string, evidenceId: string): Promise<OutcomeRecord>;
  decideOutcomeAcceptance(
    outcomeId: string,
    decision: "accept" | "rework",
    reason?: string,
    revision?: number,
    confirmedCriterionIds?: string[],
  ): Promise<OutcomeRecord>;
  listDecisions(): Promise<OutcomeDecision[]>;
  resolveDecision(
    decisionId: string,
    selectedOptions: string[],
    note?: string,
    current?: OutcomeDecision,
  ): Promise<OutcomeDecision>;
  withdrawDecision(decisionId: string, current?: OutcomeDecision): Promise<OutcomeDecision>;

  // Spec 005/006/010 Routines, Library & Plugin Center endpoints
  listRoutines(bots?: BotSummary[]): Promise<{ routines: RoutineRecord[]; calendar: CalendarFeedConfig|null }>;
  /** Routines owned by one bot (inspector scheduled-task list). */
  listBotRoutines?(botId: string): Promise<BotRoutine[]>;
  toggleRoutine(routineId: string, enabled: boolean, current?: RoutineRecord): Promise<RoutineRecord>;
  testRunRoutine(routineId: string, current?: RoutineRecord): Promise<RoutineRecord>;
  listLibrary(botId?: string): Promise<LibraryItem[]>;
  listLibraryEntries?(params?: LibraryListParams): Promise<LibraryListResponse>;
  listLibraryRecent?(limit?: number): Promise<LibraryRecentResponse>;
  updateLibraryPreferences?(hiddenBotIds: string[]): Promise<LibraryPreferencesView>;
  markLibraryEntryOpened?(entryId: string): Promise<{ ok: true; lastOpenedAt: string }>;
  updateLibraryEntryTags?(
    entryId: string,
    tags: string[],
    expectedRevision?: number,
  ): Promise<LibraryEntryView>;
  setLibraryEntryPinned?(entryId: string, pinned: boolean): Promise<LibraryEntryView>;
  trashLibraryEntry?(entryId: string): Promise<LibraryEntryView>;
  restoreLibraryEntry?(entryId: string): Promise<LibraryEntryView>;
  deleteLibraryEntryPermanently?(entryId: string): Promise<{ deleted: true }>;
  emptyLibraryTrash?(): Promise<{ deletedEntries: number }>;
  addLibraryEntryLink?(entryId: string, outcomeId: string): Promise<LibraryEntryView>;
  removeLibraryEntryLink?(
    entryId: string,
    outcomeId: string,
  ): Promise<{ removed: boolean; entry: LibraryEntryView }>;
  materializeLibraryEntry?(entryId: string): Promise<LibraryEntryView>;
  createLibraryNote?(title: string, description?: string): Promise<{ id: string }>;
  getLibraryEntry?(entryId: string): Promise<LibraryEntryView>;
  updateLibraryNote?(
    outcomeId: string,
    patch: {
      title: string;
      description: string;
      tags?: string[];
      syncToMemory?: boolean;
      expectedRevision: number;
    },
  ): Promise<OutcomeRecord>;
  mentionBotFromLibraryNote?(
    entryId: string,
    input: { targetBotId: string; prompt?: string; selectedText?: string },
  ): Promise<LibraryNoteMentionBotResult>;
  generateLibraryNoteTodos?(
    entryId: string,
    input: {
      mode: "direct" | "ai";
      items?: LibraryNoteTodoDraft[];
      botId?: string;
      dryRun?: boolean;
      clientRequestId?: string;
    },
  ): Promise<LibraryNoteGenerateTodosResult>;
  searchLibraryOutcomes?(query?: string, limit?: number): Promise<LibraryOutcomeSearchItem[]>;
  downloadLibraryOutputFile?(outputFileUrl: string): Promise<Uint8Array>;
  updateLibraryItem(
    itemId: string,
    patch: { pinned?: boolean; trashed?: boolean },
  ): Promise<LibraryItem>;
  forwardLibraryItem?(
    itemId: string,
    targetBotId: string,
    note?: string,
  ): Promise<ForwardLibraryItemResult>;
  materializeLibraryItem?(itemId: string): Promise<LibraryItem>;
  getPluginCenter(): Promise<PluginCenterSnapshot>;
  listPluginSkills?(botId?: string): Promise<PluginSkillSummary[]>;
  createPluginSkill?(input: PluginSkillInput): Promise<PluginSkillSummary>;
  updatePluginSkill?(skillId: string, input: PluginSkillInput): Promise<PluginSkillSummary>;
  deletePluginSkill?(skillId: string): Promise<void>;
  togglePluginInstall(pluginId: string, install: boolean): Promise<PluginCenterSnapshot>;
  importCustomConnector(
    kind: "mcp" | "openapi" | "url",
    name: string,
    spec: string,
    options?: OpenApiImportOptions,
  ): Promise<PluginCenterSnapshot>;
  getManagedCatalogConfig?(): Promise<ManagedCatalogConfigView>;
  saveManagedCatalogConfig?(patch: ManagedCatalogConfigUpdate): Promise<ManagedCatalogConfigView>;
  getOnlineDirectory?(params?: {
    q?: string;
    cursor?: string;
    limit?: number;
    source?: string;
  }): Promise<OnlineDirectoryPage>;
  getOnlineDirectoryApp?(id: string): Promise<OnlineDirectoryApp>;
  getOnlineDirectoryStats?(): Promise<OnlineDirectoryStats>;
  installOnlineApp?(input: InstallOnlineAppInput): Promise<PluginCenterSnapshot>;
  listPipedreamApps?(query?: string): Promise<PipedreamAppSummary[]>;
  createPipedreamConnectToken?(appSlug?: string): Promise<PipedreamConnectTokenResult>;
  listComposioApps?(query?: string): Promise<ComposioAppSummary[]>;
  initiateComposioConnection?(appKey: string, redirectUri?: string): Promise<ComposioInitiateResult>;
  connectPipedream?(input: ConnectPipedreamInput): Promise<PluginCenterSnapshot>;
  connectComposio?(input: ConnectComposioInput): Promise<PluginCenterSnapshot>;
  updateLazyToolPolicy(
    toolName: string,
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot>;
  updateLazyToolPoliciesBatch?(
    toolNames: string[],
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot>;
  updateLazyThreshold(threshold: number): Promise<PluginCenterSnapshot>;
  /** Return every plugin tool to the smart defaults (read = allow, write = ask, loading = auto). */
  resetToolPolicies?(): Promise<PluginCenterSnapshot>;

  // Spec 010.1 Plugin Connections, Configuration, Pairing, OAuth & Notifications
  getPluginManagement?(): Promise<PluginManagementSnapshot>;
  // Spec 012.1 — plugin studio (drafts) and plugin sources
  importPluginArchive?(bytes: Uint8Array): Promise<PluginDraftView>;
  /** Goals calendar Google overlay: calendars of a `google-calendar` connection. */
  listExternalCalendars?(connectionId: string): Promise<{
    calendars: ExternalCalendarSummary[];
    unavailable?: ExternalCalendarUnavailable;
  }>;
  /** Goals calendar Google overlay: read-only events in `[from, to)` (≤ 93 days). */
  listExternalCalendarEvents?(input: {
    connectionId: string;
    calendarId: string;
    from: string;
    to: string;
    busyOnly: boolean;
  }): Promise<{ items: ExternalCalendarItem[]; unavailable?: ExternalCalendarUnavailable }>;
  // Spec 012.1 — user location sharing
  getLocationState?(): Promise<UserLocationStateView>;
  updateLocationSharing?(input: {
    enabled: boolean;
    expectedRevision: string;
  }): Promise<UserLocationStateView>;
  putUserLocation?(input: {
    fix: DeviceLocationFix;
    sharingRevision: string;
  }): Promise<UserLocationStateView>;
  clearUserLocation?(): Promise<UserLocationStateView>;
  importPluginFiles?(files: Record<string, string>): Promise<PluginDraftView>;
  importPluginUrl?(url: string): Promise<PluginDraftView>;
  savePluginDraft?(id: string, manifest: Record<string, unknown>): Promise<PluginDraftView>;
  deletePluginDraft?(id: string): Promise<void>;
  installPluginDraft?(id: string): Promise<void>;
  exportPluginPackage?(id: string, draft: boolean): Promise<Blob>;
  createPluginSource?(input: { name: string; url: string }): Promise<PluginSourceView>;
  updatePluginSource?(
    id: string,
    input: { name: string; url: string; enabled?: boolean },
  ): Promise<PluginSourceView>;
  deletePluginSource?(id: string): Promise<void>;
  refreshPluginSource?(id: string): Promise<PluginSourceView>;
  installPluginManifest?(manifest: Record<string, unknown>, sourceId?: string): Promise<void>;
  getPluginConnectionConfiguration?(connectionId: string): Promise<PluginConnectionConfiguration>;
  savePluginConnectionConfiguration?(
    connectionId: string,
    req: ConfigureConnectionRequest,
  ): Promise<PluginConnectionConfiguration>;
  connectPluginConnection?(connectionId: string): Promise<PluginConnection>;
  disconnectPluginConnection?(connectionId: string): Promise<PluginConnection>;
  restartPluginConnection?(connectionId: string): Promise<PluginConnection>;
  testPluginConnection?(connectionId: string): Promise<PluginTestResult>;
  getPluginConnectionStatuses?(connectionIds: string[]): Promise<PluginConnectionStatusItem[]>;
  createPluginConnectionAccount?(
    connectionId: string,
    accountLabel: string,
  ): Promise<PluginConnection>;
  renamePluginConnectionAccount?(
    connectionId: string,
    accountLabel: string,
  ): Promise<PluginConnection>;
  deletePluginConnectionAccount?(connectionId: string): Promise<void>;
  pollPluginDeviceLink?(
    connectionId: string,
    req: PluginDeviceLinkPollRequest,
  ): Promise<PluginDeviceLinkPollResult>;
  cancelPluginDeviceLink?(connectionId: string): Promise<void>;
  discoverSlackChrome?(
    connectionId: string,
    machineId?: string,
  ): Promise<SlackChromeDiscoverResult>;
  connectSlackChrome?(
    connectionId: string,
    req: SlackChromeConnectRequest,
  ): Promise<SlackChromeConnectResult>;
  decideHostActionApproval?(
    approvalId: string,
    decision: "approve" | "deny",
  ): Promise<void>;
  dshPairPluginConnection?(
    connectionId: string,
    req: DshPairRequest,
  ): Promise<DshPairResult>;
  startPluginOAuth?(
    connectionId: string,
    req: StartPluginOAuthRequest,
  ): Promise<StartPluginOAuthResult>;
  completePluginOAuthCallback?(
    connectionId: string,
    req: PluginOAuthCallbackRequest,
  ): Promise<PluginOAuthExchangeResult>;
  submitPluginManualAuth?(
    connectionId: string,
    req: ManualPluginAuthRequest,
  ): Promise<PluginOAuthExchangeResult>;
  cancelPluginOAuth?(
    connectionId: string,
    req?: { state?: string; redirectUri?: string },
  ): Promise<void>;
  getPluginNotificationSubscription?(
    connectionId: string,
  ): Promise<PluginNotificationSubscription>;
  updatePluginNotificationSubscription?(
    connectionId: string,
    subscription: PluginNotificationSubscription,
  ): Promise<PluginNotificationSubscription>;
  testPluginNotification?(connectionId: string): Promise<PluginNotificationTestOutcome>;
  getPluginMessagingBinding?(connectionId: string): Promise<PluginMessagingBindingView>;
  savePluginMessagingBinding?(
    connectionId: string,
    req: UpsertPluginMessagingBindingRequest,
  ): Promise<PluginMessagingBindingView>;
  deletePluginMessagingBinding?(connectionId: string): Promise<{ deleted: boolean }>;
  getDingTalkWorkspaceRuntime?(force?: boolean): Promise<DingTalkStatus>;
  postDingTalkWorkspaceRuntime?(input: DingTalkActionInput): Promise<DingTalkStatus>;

  // Spec 017 — Storage plugin browsing, import, per-bot access grants & approvals
  getPluginsComposer?(): Promise<{
    plugins: unknown[];
    storageConnections: ComposerStorageConnection[];
  }>;
  listStorageRoots?(connectionId: string): Promise<StorageRoot[]>;
  listStorageEntries?(
    connectionId: string,
    params?: {
      rootId?: string;
      parentId?: string;
      cursor?: string;
      limit?: number;
      q?: string;
    },
  ): Promise<StorageListResult>;
  getStorageThumbnailUrl?(connectionId: string, itemId: string, rootId?: string): string;
  fetchStorageThumbnailBlobUrl?(
    connectionId: string,
    itemId: string,
    rootId?: string,
    signal?: AbortSignal,
  ): Promise<string | null>;
  importStorageFiles?(
    connectionId: string,
    items: StorageImportRequestItem[],
    signal?: AbortSignal,
  ): Promise<StorageImportBatchResult>;
  getStorageBotAccess?(connectionId: string): Promise<StorageBotAccessSnapshot>;
  replaceStorageBotAccess?(
    connectionId: string,
    grants: Array<{
      botId: string;
      permissions: StoragePermission[];
      allowedScopes: StorageScope[];
      requireWriteApproval: boolean;
    }>,
  ): Promise<StorageBotAccessSnapshot>;
  patchStorageBotAccess?(
    connectionId: string,
    botId: string,
    patch: {
      permissions: StoragePermission[];
      allowedScopes: StorageScope[];
      requireWriteApproval: boolean;
    },
  ): Promise<StorageBotAccessSnapshot>;
  approveApprovalRequest?(
    approvalId: string,
    options?: {
      alwaysAllowTool?: boolean;
      alwaysAllowPlugin?: boolean;
      allowInRoutines?: boolean;
      grantMode?: import("./types").CredentialGrantMode;
      grantDurationSeconds?: number;
    },
  ): Promise<Record<string, unknown>>;
  denyApprovalRequest?(approvalId: string): Promise<Record<string, unknown>>;
  listRoutineCredentialGrants?(botId?: string): Promise<import("./types").RoutineCredentialGrant[]>;
  revokeRoutineCredentialGrant?(
    grantId: string,
  ): Promise<{ ok: boolean; revoked: boolean; id: string }>;

  // Spec 012 Task 2.3 — Settings, VNC One-Time Ticket & Live Voice Opus
  getSettingsWorkspace(): Promise<SettingsWorkspaceSnapshot>;
  saveModelProvider(provider: ModelProviderItem): Promise<SettingsWorkspaceSnapshot>;
  testModelProvider(providerId: string): Promise<SettingsWorkspaceSnapshot>;
  updateServerRuntime(patch: Partial<ServerRuntimeConfig>): Promise<SettingsWorkspaceSnapshot>;
  /** Owner-only one-time ticket for an OutcomeGo import that replaces all server data. */
  prepareOutcomeGoReplace?(input: { copyWorkspace: boolean }): Promise<{ ticket: string }>;
  // Spec 022 / 022.1 — Storage Management
  getStorageSummary?(): Promise<import("./types").StorageSummaryView>;
  getStorageSettings?(): Promise<import("./types").StoragePolicyResponse>;
  updateStorageSettings?(
    input: import("./types").StoragePolicySettings,
  ): Promise<import("./types").StoragePolicyResponse>;
  cleanupStorageBots?(
    input: import("./types").CleanupStorageBotsRequest,
  ): Promise<import("./types").CleanupStorageBotsResponse>;
  cleanupStorageAttachments?(
    input: import("./types").CleanupStorageAttachmentsRequest,
  ): Promise<import("./types").CleanupStorageAttachmentsResponse>;
  cleanupStorageLogs?(
    input: import("./types").CleanupStorageLogsRequest,
  ): Promise<import("./types").CleanupStorageLogsResponse>;
  cleanupStorageSandbox?(
    input: import("./types").CleanupStorageSandboxRequest,
  ): Promise<import("./types").CleanupStorageSandboxResponse>;
  updateWebProvider(providerId: string, enabled: boolean): Promise<SettingsWorkspaceSnapshot>;
  updateNotificationPrefs(
    patch: Partial<SettingsWorkspaceSnapshot["notifications"]>,
  ): Promise<SettingsWorkspaceSnapshot>;
  issueVncTicket(
    botId: string,
    grant?: { controlId: string; generation: number },
  ): Promise<ScreenVncTicket>;
  setScreenTakeover(botId: string, input: ScreenTakeoverInput): Promise<ScreenTakeoverResult>;
  screenClipboard?(
    botId: string,
    input: {
      operation: "copy" | "paste" | "cut";
      text?: string;
      controlId?: string;
      generation?: number;
    },
  ): Promise<{ operation: string; text: string; selectionOwnerAlive: boolean }>;

  // First-run onboarding: inference provider setup & first bot creation
  listInferencePresets(): Promise<InferenceProviderPreset[]>;
  detectLocalProviders?(signal?: AbortSignal): Promise<LocalInferenceEndpoint[]>;
  getInferenceSettings(providerId?: string): Promise<InferenceSettingsView>;
  connectInferenceProvider(input: ConnectInferenceProviderInput): Promise<ConnectedInferenceProvider>;
  startProviderAuth(providerId: string, method: ProviderAuthSession["method"], createProfile?: boolean): Promise<ProviderAuthSession>;
  getProviderAuth(sessionId: string): Promise<ProviderAuthSession>;
  respondProviderAuth(sessionId: string, value: string, profileName?: string): Promise<ProviderAuthSession>;
  cancelProviderAuth(sessionId: string): Promise<void>;
  selectInferenceModel(selection: InferenceSelection, signal?: AbortSignal): Promise<InferenceSelection>;
  testInference(selection: { providerId: string; modelId: string }, signal?: AbortSignal): Promise<InferenceTestResult>;
  createBot(input: CreateBotInput): Promise<CreateBotResult>;
  clearBotHistory?(botId: string): Promise<ClearBotHistoryResult>;
  deleteBot?(botId: string, options?: { confirm?: boolean }): Promise<DeleteBotResult>;

  // Complete Settings Modal APIs (wired to real botseat-server routes)
  getTimeZone?(): Promise<UserTimeZoneView>;
  patchTimeZone?(patch: {
    detectedTimeZone?: string;
    overrideTimeZone?: string | null;
  }): Promise<UserTimeZoneView>;
  getNotificationPreferences?(): Promise<NotificationPreferencesView>;
  patchNotificationPreferences?(patch: {
    desktopEnabled?: boolean;
    onlyWhenUnfocused?: boolean;
    smartEnabled?: boolean;
    botMessageLevel?: "every_message" | "final_only";
  }): Promise<NotificationPreferencesView>;
  getFeatureSettings?(): Promise<FeatureSettingsView>;
  patchFeatureSettings?(patch: Record<string, unknown>): Promise<FeatureSettingsView>;
  getWorkspaceTokenUsage?(window?: string): Promise<WorkspaceTokenUsageView>;
  getWorkspaceProjectTokenUsage?(window?: string): Promise<WorkspaceProjectTokenUsageView>;
  getPersonalTokenUsageDetails?(
    period: PersonalUsagePeriod,
    tzOffsetMinutes: number,
  ): Promise<PersonalTokenUsageDetailsView>;
  disconnectInferenceProvider?(providerId: string): Promise<void>;
  removeCustomInferenceProvider?(providerId: string): Promise<void>;
  getImageGenerationSettings?(): Promise<ImageGenerationSettingsView>;
  putImageGenerationSettings?(input: {
    enabled?: boolean;
    model: ImageModelRef | null;
    editModel: ImageModelRef | null;
    maxCallsPerTurn: number | null;
  }): Promise<ImageGenerationSettingsView>;
  listImageGenerationModels?(providerId: string): Promise<ImageCandidateModelView[]>;
  testImageGeneration?(input: {
    providerId: string;
    modelId: string;
    mode: "generate" | "edit";
  }): Promise<ImageGenerationTestResult>;
  getTranscriptionSettings?(): Promise<TranscriptionSettingsView>;
  putTranscriptionSettings?(input: {
    enabled: boolean;
    provider: string;
    baseUrl?: string | null;
    model: string;
    language: string;
    apiKey?: string | null;
    clearApiKey?: boolean;
  }): Promise<TranscriptionSettingsView>;
  checkTranscription?(): Promise<TranscriptionCheckResult>;
  getVoiceSettings?(): Promise<VoiceSettingsFullView>;
  putVoiceSettings?(input: Record<string, unknown>): Promise<VoiceSettingsFullView>;
  checkVoiceStage?(stage: "stt" | "tts"): Promise<VoiceCheckResultView>;
  previewVoiceTts?(): Promise<Blob>;
  listVoiceLocalModels?(): Promise<VoiceLocalModelsView>;
  runVoiceLocalModelAction?(input: {
    modelId: string;
    action: VoiceLocalModelAction;
  }): Promise<Record<string, unknown>>;
  createVoiceSession?(input: VoiceSessionCreateInput): Promise<VoiceSessionTicketView>;
  endVoiceSession?(sessionId: string): Promise<{ ok: boolean }>;
  issueVoiceReconnectTicket?(sessionId: string): Promise<VoiceSessionTicketView>;
  resolveVoiceWebSocketUrl?(path: string): string;
  listExecutionEnvironments?(): Promise<{ computers: ExecutionEnvironmentView[] }>;
  createExecutionEnvironment?(input: {
    name: string;
    endpointUrl: string;
    controlToken?: string;
    browserProfileMode: "shared" | "isolated";
    isDefault?: boolean;
    notes?: string;
    viewerPortBase?: number | null;
  }): Promise<ExecutionEnvironmentView>;
  updateExecutionEnvironment?(
    id: string,
    patch: {
      name?: string;
      endpointUrl?: string;
      controlToken?: string;
      browserProfileMode?: "shared" | "isolated";
      isDefault?: boolean;
      notes?: string | null;
      viewerPortBase?: number | null;
    },
  ): Promise<ExecutionEnvironmentView>;
  deleteExecutionEnvironment?(
    id: string,
    opts?: { reassignToDefault?: boolean },
  ): Promise<void>;
  testExecutionEnvironment?(id: string): Promise<ExecutionEnvironmentTestResult>;
  getExecutionEnvironmentsTelemetry?(): Promise<{ items: CloudComputerTelemetryItem[] }>;
  // Server-persisted sidebar layout (pins + sections), shared by every client of the account
  getSidebarLayout?(): Promise<SidebarLayoutSaved>;
  saveSidebarLayout?(write: SidebarLayoutWrite): Promise<SidebarLayoutSaved>;
  getBrowserNetworkSettings?(computerId?: string): Promise<BrowserNetworkConfigView>;
  patchBrowserNetworkSettings?(patch: {
    mode?: string;
    machineId?: string | null;
    sourceOrder?: string[];
    expectedRevision?: number;
    computerId?: string;
  }): Promise<BrowserNetworkConfigView>;
  retryBrowserNetwork?(): Promise<BrowserNetworkConfigView>;
  probeBrowserNetworkEgress?(computerId?: string): Promise<BrowserNetworkEgressView>;
  probeBrowserNetworkQuality?(computerId?: string): Promise<BrowserNetworkQualityView>;
  getComputerNetworkPolicy?(computerId?: string): Promise<ComputerNetworkPolicyView>;
  patchComputerNetworkPolicy?(patch: {
    computerId?: string;
    mode: ComputerNetworkPolicyMode;
    rules: ComputerNetworkPolicyRule[];
    expectedRevision: number;
  }): Promise<ComputerNetworkPolicyView>;
  getComputerDisplay?(computerId?: string): Promise<ComputerDisplayConfigView>;
  saveComputerDisplay?(input: {
    width: number;
    height: number;
    computerId?: string;
  }): Promise<ComputerDisplayConfigView>;
  getExecutionEnvironmentResources?(computerId: string): Promise<ComputerResourceLimitsView>;
  saveExecutionEnvironmentResources?(
    computerId: string,
    input: {
      cpuLimitCores: number | null;
      memoryLimitBytes: number | null;
      dockerConfig?: ComputerDockerConfig;
    },
  ): Promise<ComputerResourceLimitsView>;
  listOutcomeAutoAcceptRules?(): Promise<OutcomeAutoAcceptRuleView[]>;
  createOutcomeAutoAcceptRule?(input: {
    name: string;
    routineId?: string | null;
    botId?: string | null;
    sourceKind?: string | null;
  }): Promise<OutcomeAutoAcceptRuleView>;
  updateOutcomeAutoAcceptRule?(
    id: string,
    patch: {
      name?: string;
      routineId?: string | null;
      botId?: string | null;
      sourceKind?: string | null;
      enabled?: boolean;
    },
  ): Promise<OutcomeAutoAcceptRuleView>;
  deleteOutcomeAutoAcceptRule?(id: string): Promise<void>;
  listPluginWork?(): Promise<PluginWorkRecord[]>;
  acknowledgePluginWork?(id: string, revision: number): Promise<void>;
  rotateCalendarFeed?(id: string): Promise<CalendarFeedRecord>;
  rotateCalendarSyncAccount?(id: string): Promise<CalendarSyncAccountRecord>;
  listCalendarFeeds?(): Promise<CalendarFeedRecord[]>;
  createCalendarFeed?(name: string): Promise<CalendarFeedRecord>;
  deleteCalendarFeed?(id: string): Promise<void>;
  listCalendarSyncAccounts?(): Promise<CalendarSyncAccountRecord[]>;
  createCalendarSyncAccount?(label: string, writable?: boolean): Promise<CalendarSyncAccountRecord>;
  deleteCalendarSyncAccount?(id: string): Promise<void>;
  getSystemVersion?(): Promise<SystemVersionView>;
  getSystemUpdate?(): Promise<ServerUpdateView>;
  triggerSystemUpdate?(targetVersion?: string): Promise<ServerUpdateView>;
  getBusyBots?(): Promise<BusyBotsView>;
  stopBot?(botId: string): Promise<void>;
  getUpdateChannel?(): Promise<{ channel: "stable" | "beta" }>;
  putUpdateChannel?(channel: "stable" | "beta"): Promise<{ channel: "stable" | "beta" }>;
  getSystemActivity?(): Promise<SystemActivityView>;
  getAutomationWebhookPublicUrl?(): Promise<AutomationWebhookPublicUrlView>;
  putAutomationWebhookPublicUrl?(publicUrl: string): Promise<AutomationWebhookPublicUrlView>;
  checkAutomationWebhookPublicUrl?(publicUrl: string): Promise<AutomationWebhookPublicUrlCheck>;
  getPluginWebhookBaseUrl?(): Promise<PluginWebhookBaseUrlView>;
  putPluginWebhookBaseUrl?(baseUrl: string | null): Promise<PluginWebhookBaseUrlView>;
  listMachines?(): Promise<HostMachinePublicView[]>;
  patchMachine?(machineId: string, enabled: boolean): Promise<HostMachinePublicView>;
  deleteMachine?(machineId: string): Promise<void>;
  cleanupMachines?(mode: "offline" | "duplicates"): Promise<void>;
  getWebProvidersConfig?(): Promise<WebProvidersFullView>;
  patchWebProvidersConfig?(patch: {
    search?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    fetch?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    keys?: Array<{ tool: WebToolKind; provider: string; apiKey: string | null }>;
  }): Promise<WebProvidersFullView>;
  checkWebProviderConfig?(tool: WebToolKind, provider: string): Promise<WebProvidersFullView>;

  // Spec 005.3 — Task Executor Profiles & Global Disabled Tools
  getTaskSettings?(): Promise<TaskConfiguration>;
  updateTaskSettings?(config: TaskConfiguration): Promise<TaskConfiguration>;

  // User profile (display name + avatar)
  getProfile?(): Promise<UserProfileView>;
  updateProfile?(patch: { displayName?: string; addressName?: string }): Promise<UserProfileView>;
  uploadProfileAvatar?(bytes: Uint8Array, mimeType: string): Promise<UserProfileView>;
  deleteProfileAvatar?(): Promise<UserProfileView>;

  // Spec 005.1 — Bot & Group Inspector Settings, Identity History, Memory & Routines
  getBotDetail?(botId: string): Promise<BotSummary>;
  updateBot?(botId: string, input: UpdateBotInput): Promise<BotSummary>;
  uploadBotAvatar?(botId: string, bytes: Uint8Array, mimeType: string): Promise<BotSummary | null>;
  deleteBotAvatar?(botId: string): Promise<BotSummary | null>;
  listBotIdentityRevisions?(botId: string): Promise<BotIdentityRevision[]>;
  getBotIdentityRevision?(botId: string, revisionId: string): Promise<BotIdentityRevision>;
  restoreBotIdentityRevision?(
    botId: string,
    revisionId: string,
  ): Promise<{ revision: BotIdentityRevision; bot?: BotSummary }>;
  listBotMemories?(botId: string): Promise<BotMemoryListResponse>;
  createBotMemory?(botId: string, input: BotMemoryCreateInput): Promise<BotMemoryMutationResult>;
  updateBotMemory?(
    botId: string,
    memoryId: string,
    input: BotMemoryUpdateInput,
  ): Promise<BotMemoryMutationResult>;
  deleteBotMemory?(botId: string, memoryId: string): Promise<void>;
  clearBotMemories?(botId: string): Promise<void>;
  listBotMemorySnapshots?(botId: string): Promise<BotMemorySnapshotSummary[]>;
  getBotMemorySnapshot?(botId: string, snapshotId: string): Promise<BotMemorySnapshotDetail>;
  restoreBotMemorySnapshot?(botId: string, snapshotId: string): Promise<void>;
  getBotMemoryCuration?(botId: string): Promise<BotMemoryCurationView>;
  updateBotMemoryCuration?(
    botId: string,
    patch: { enabled?: boolean; scheduleTime?: string; applyMode?: BotDreamApplyMode },
  ): Promise<BotMemoryCurationView>;
  runBotMemoryCuration?(botId: string): Promise<BotMemoryCurationRunResult>;
  listBotDreams?(botId: string): Promise<BotDream[]>;
  getBotDream?(botId: string, dreamId: string): Promise<BotDream>;
  reviewBotDream?(
    botId: string,
    dreamId: string,
    input: BotDreamReviewInput,
  ): Promise<BotDreamReviewResult>;
  updateGroupProfile?(
    channelId: string,
    input: { name?: string; description?: string },
  ): Promise<void>;
  uploadGroupAvatar?(channelId: string, bytes: Uint8Array, mimeType?: string): Promise<void>;
  deleteGroupAvatar?(channelId: string): Promise<void>;
  /** Disband a group chat: removes the group, its messages and group routines. */
  deleteGroup?(channelId: string): Promise<void>;
  updateGroupMembers?(
    channelId: string,
    memberBotIds: string[],
    coordinatorBotId?: string | null,
  ): Promise<string[]>;
  updateGroupCoordination?(
    channelId: string,
    input: GroupCoordinationUpdateInput,
  ): Promise<void>;
  setChannelNotificationMute?(channelId: string, muted: boolean): Promise<void>;
  getGroupTasksSummary?(channelId: string, signal?: AbortSignal): Promise<GroupTasksSummaryView>;
  getRoutineDetail?(routineId: string): Promise<BotRoutine>;
  createBotRoutine?(botId: string, input: CreateOrUpdateRoutineInput): Promise<BotRoutine>;
  createGroupRoutine?(channelId: string, input: CreateOrUpdateRoutineInput): Promise<BotRoutine>;
  updateRoutine?(routineId: string, input: Partial<CreateOrUpdateRoutineInput>): Promise<BotRoutine>;
  deleteRoutine?(routineId: string): Promise<void>;
  listRoutineExecutions?(routineId: string): Promise<RoutineExecutionView[]>;
  getRoutineWebhook?(routineId: string): Promise<RoutineWebhookDetail | null>;
  rotateRoutineWebhook?(routineId: string): Promise<RoutineWebhookDetail>;
  listAutomationWebhooks?(): Promise<AutomationWebhookSubscription[]>;
  createAutomationWebhook?(
    input: CreateAutomationWebhookInput,
  ): Promise<{ webhook: AutomationWebhookSubscription; secret: string }>;
  updateAutomationWebhook?(
    webhookId: string,
    input: UpdateAutomationWebhookInput,
  ): Promise<AutomationWebhookSubscription>;
  deleteAutomationWebhook?(webhookId: string): Promise<void>;

  // Spec 023 — Parallel Tasks & Temporary Sessions
  listBotTasks?(
    botId: string,
    options?: { includeCompleted?: boolean; limit?: number },
  ): Promise<BotTaskView[]>;
  createQuickTask?(botId: string, input: CreateQuickTaskInput): Promise<CreateQuickTaskResult>;
  getBotTask?(botId: string, taskId: string): Promise<BotTaskDetailView>;
  sendBotTaskMessage?(
    botId: string,
    taskId: string,
    input: { content: string; clientId: string; generation?: number },
  ): Promise<PostBotTaskMessageResult>;
  stopBotTask?(
    botId: string,
    taskId: string,
    input?: { generation?: number },
  ): Promise<StopBotTaskResult>;
  markBotTaskViewed?(
    botId: string,
    taskId: string,
    input?: { generation?: number },
  ): Promise<BotTaskDetailView>;
  shareBotTaskResult?(
    botId: string,
    taskId: string,
    input?: { generation?: number },
  ): Promise<ShareBotTaskResult>;
  deleteBotTask?(botId: string, taskId: string): Promise<{ deleted: boolean; taskId: string }>;
  clearFinishedBotTasks?(botId: string): Promise<{ deletedIds: string[]; deletedCount: number }>;
  listSideChats?(botId: string): Promise<SideChatView[]>;
  createSideChat?(botId: string, input: CreateSideChatInput): Promise<CreateSideChatResult>;
  updateSideChat?(
    botId: string,
    channelId: string,
    input: { name?: string; isOpen?: boolean },
  ): Promise<SideChatView>;
  deleteSideChat?(botId: string, channelId: string): Promise<DeleteSideChatResult>;
}

function resolveFetchImpl(custom?: typeof fetch): typeof fetch {
  return custom ?? ((input, init) => globalThis.fetch(input, init));
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

const UUID_V4_LOOSE_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function isUuidLike(candidate: string | null | undefined): candidate is string {
  return typeof candidate === "string" && UUID_V4_LOOSE_RE.test(candidate);
}

export class HttpWorkspaceApi implements WorkspaceApi {
  private readonly baseUrl: string;
  private readonly getToken: () => string | null;
  private readonly onUnauthorized?: () => void;
  private readonly fetchImpl: typeof fetch;

  constructor(options: ApiClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.getToken = options.getToken;
    this.onUnauthorized = options.onUnauthorized;
    this.fetchImpl = resolveFetchImpl(options.fetchImpl);
  }

  private channelMessageEndpoint(messageId: string, action: string): string {
    return `/api/v0/channel-messages/${encodeURIComponent(messageId)}/${action}`;
  }

  private pluginConnEndpoint(connectionId: string, suffix: string): string {
    return `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/${suffix}`;
  }

  private inferenceProviderEndpoint(providerId: string, suffix?: string): string {
    const base = `/api/v0/inference-providers/${encodeURIComponent(providerId)}`;
    return suffix ? `${base}/${suffix}` : base;
  }

  getBaseUrl(): string {
    return this.baseUrl;
  }

  getAuthToken(): string | null {
    return this.getToken();
  }

  buildHeaders(extra?: Record<string, string>): HeadersInit {
    const headers: Record<string, string> = {
      Accept: "application/json",
      [CLIENT_CAPABILITIES_HEADER]: DESKTOP_CLIENT_CAPABILITIES.join(","),
      [CLIENT_TYPE_HEADER]: resolveDesktopOrWebClientType(),
      "x-botseat-capabilities": "parallelTasksV1",
      ...extra,
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    return headers;
  }

  async getEffectiveEnterprisePolicy(
    etag?: string,
  ): Promise<
    | { notModified: true }
    | { notModified: false; etag?: string; policy: EnterpriseEffectivePolicySnapshot }
    | null
  > {
    const headers = this.buildHeaders(etag ? { "If-None-Match": etag } : undefined);
    try {
      const resp = await this.fetchImpl(`${this.baseUrl}/api/v1/me/effective-policy`, {
        method: "GET",
        credentials: "include",
        headers,
      });
      if (resp.status === 304) return { notModified: true };
      if (!resp.ok) return null;
      const nextEtag = resp.headers.get("etag") ?? undefined;
      const policy = (await resp.json()) as EnterpriseEffectivePolicySnapshot;
      return { notModified: false, etag: nextEtag, policy };
    } catch {
      return null;
    }
  }

  private async request<T>(
    path: string,
    init: RequestInit = {},
    allowUnauthorizedCallback = true,
  ): Promise<T> {
    const url = `${this.baseUrl}${path}`;
    const headers = this.buildHeaders(
      init.body ? { "Content-Type": "application/json" } : undefined,
    );

    let response: Response;
    try {
      response = await this.fetchImpl(url, {
        ...init,
        credentials: "include",
        headers: {
          ...headers,
          ...(init.headers as Record<string, string> | undefined),
        },
      });
    } catch (err) {
      throw new BotSeatApiError({
        code: "network_unreachable",
        message: err instanceof Error ? err.message : "Network request failed",
        status: 0,
      });
    }

    if (response.status === 401 && allowUnauthorizedCallback) {
      this.onUnauthorized?.();
    }

    const text = await response.text();
    let parsed: unknown = null;
    if (text) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
    }

    if (!response.ok) {
      const errObj =
        parsed && typeof parsed === "object" && "error" in parsed
          ? (parsed as { error?: { code?: string; message?: string; details?: unknown } }).error
          : null;
      throw new BotSeatApiError({
        code: errObj?.code ?? `http_${response.status}`,
        message: errObj?.message ?? (text || `Request failed (${response.status})`),
        status: response.status,
        details: errObj?.details,
      });
    }

    return parsed as T;
  }

  async requestJson<T = unknown>(path: string, init: RequestInit = {}): Promise<T> {
    return this.request<T>(path, init);
  }

  async requestRaw(path: string, init: RequestInit = {}): Promise<Response> {
    let response: Response;
    try {
      response = await this.fetchImpl(`${this.baseUrl}${path}`, {
        ...init,
        credentials: "include",
        headers: {
          ...(this.buildHeaders() as Record<string, string>),
          ...(init.headers as Record<string, string> | undefined),
        },
      });
    } catch (err) {
      throw new BotSeatApiError({
        code: "network_unreachable",
        message: err instanceof Error ? err.message : "Network request failed",
        status: 0,
      });
    }
    if (response.status === 401) this.onUnauthorized?.();
    if (!response.ok) {
      const text = await response.text();
      type ErrBody = { code?: string; message?: string; details?: unknown };
      let errObj: ErrBody | null = null;
      try {
        const parsed = JSON.parse(text) as { error?: ErrBody };
        errObj = parsed.error ?? null;
      } catch {
        errObj = null;
      }
      throw new BotSeatApiError({
        code: errObj?.code ?? `http_${response.status}`,
        message: errObj?.message ?? (text || `Request failed (${response.status})`),
        status: response.status,
        details: errObj?.details,
      });
    }
    return response;
  }

  async getAuthConfig(): Promise<AuthConfigResponse> {
    return this.request<AuthConfigResponse>("/api/auth/config", { method: "GET" }, false);
  }

  async getAuthSession(): Promise<import("./types").AuthSessionResponse | null> {
    try {
      return await this.request<import("./types").AuthSessionResponse>(
        "/api/auth/get-session",
        { method: "GET", cache: "no-store" },
        false,
      );
    } catch {
      return null;
    }
  }

  async getEnterpriseInstanceProvisionStatus(
    autoStart = false,
  ): Promise<EnterpriseInstanceProvisionStatus | null> {
    try {
      const qs = autoStart ? "?autoStart=true" : "";
      return await this.request<EnterpriseInstanceProvisionStatus>(
        `/api/v1/me/instance/provision-status${qs}`,
        { method: "GET", cache: "no-store" },
      );
    } catch (err) {
      if (err instanceof BotSeatApiError && (err.status === 404 || err.status === 405)) {
        return null;
      }
      throw err;
    }
  }

  async login(
    username: string,
    password: string,
    action: "login" | "setup" = "login",
    setupCode?: string,
  ): Promise<LoginResponse> {
    return this.request<LoginResponse>(
      action === "setup" ? "/api/auth/setup" : "/api/auth/login",
      {
        method: "POST",
        body: JSON.stringify({ username, password, setupCode: action === "setup" ? setupCode : undefined }),
        ...(setupCode ? { redirect: "error" as const } : {}),
      },
      false,
    );
  }

  async signOut(): Promise<void> {
    await this.request<{ ok: boolean }>("/api/auth/sign-out", { method: "POST" }, false);
  }

  async getClientBootstrap(): Promise<ClientBootstrapSnapshot> {
    return this.request<ClientBootstrapSnapshot>("/api/v0/client-bootstrap", { method: "GET" });
  }

  async getChannelUnread(): Promise<Record<string, ChannelUnread> | undefined> {
    const state = await this.request<{ unreadByChannel?: Record<string, ChannelUnread> }>(
      "/api/v0/notification-state?unreadOnly=true",
      { cache: "no-store" },
    );
    return state.unreadByChannel;
  }

  async markChannelRead(
    channelId: string,
    throughSequence: string,
    throughNotificationSequence: string,
  ): Promise<void> {
    const receipt = {
      throughSequence,
      throughNotificationSequence,
    };
    await this.request(`/api/v0/channels/${encodeURIComponent(channelId)}/read`, {
      method: "POST",
      body: JSON.stringify(receipt),
    });
  }

  async getActivityPanel(): Promise<ActivityPanelOverview> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/activity/panel", {
      method: "GET",
    });
    const bots = Array.isArray(raw.bots) ? raw.bots : [];
    const items = bots.map((b, idx) => {
      const rec = (b && typeof b === "object" ? b : {}) as Record<string, unknown>;
      return {
        id: String(rec.botId ?? rec.id ?? idx),
        title: String(rec.summary ?? rec.title ?? rec.name ?? "Active task"),
        botName:
          typeof rec.botName === "string"
            ? rec.botName
            : typeof rec.name === "string"
              ? rec.name
              : undefined,
        status: String(rec.status ?? "idle"),
        updatedAt: String(rec.updatedAt ?? new Date().toISOString()),
      };
    });
    return {
      runningCount: Number(raw.runningCount ?? raw.activeRunsCount ?? 0),
      needsMeCount: Number(raw.needsMeCount ?? raw.pendingApprovalsCount ?? 0),
      items,
    };
  }

  getBotActivityTasks(botId: string) {
    return this.activityTasks("bots", botId);
  }

  getGroupActivityTasks(channelId: string) {
    return this.activityTasks("groups", channelId);
  }

  async getBotPendingApprovals(botId: string): Promise<ActivityPendingApproval[]> {
    const raw = await this.request<{ approvals?: unknown[] }>(
      `/api/v0/activity/panel/bots/${encodeURIComponent(botId)}`,
      { method: "GET" },
    );
    const list = Array.isArray(raw?.approvals) ? raw.approvals : [];
    return list
      .filter((entry): entry is Record<string, unknown> => Boolean(entry && typeof entry === "object"))
      .map((rec) => ({
        id: String(rec.id ?? ""),
        kind: String(rec.kind ?? ""),
        status: String(rec.status ?? "pending"),
        title: String(rec.title ?? "Approval required"),
        preview: String(rec.preview ?? ""),
        recipient: typeof rec.recipient === "string" ? rec.recipient : undefined,
        detail: typeof rec.detail === "string" ? rec.detail : undefined,
        bodyPreview: typeof rec.bodyPreview === "string" ? rec.bodyPreview : undefined,
        messageId: typeof rec.messageId === "string" ? rec.messageId : undefined,
        channelId: typeof rec.channelId === "string" ? rec.channelId : undefined,
        createdAt: typeof rec.createdAt === "string" ? rec.createdAt : undefined,
      }))
      .filter((a) => a.id.length > 0);
  }

  async decideActivityApproval(
    approvalId: string,
    action: "approve" | "reject",
  ): Promise<{ id: string; status: string; kind?: string }> {
    return this.request<{ id: string; status: string; kind?: string }>(
      `/api/v0/activity/panel/approvals/${encodeURIComponent(approvalId)}/${action}`,
      { method: "POST", body: JSON.stringify({}) },
    );
  }

  private async activityTasks(scope: "bots" | "groups", id: string): Promise<ActivityLogTask[]> {
    const raw = await this.request<{ today?: unknown[]; earlier?: unknown[] }>(
      `/api/v0/activity/panel/${scope}/${encodeURIComponent(id)}`,
      { method: "GET" },
    );
    return [...(raw?.today ?? []), ...(raw?.earlier ?? [])]
      .map(normalizeActivityLogTask)
      .filter((t): t is ActivityLogTask => t !== null);
  }

  async getActivityTaskDetail(taskId: string): Promise<ActivityLogTaskDetail> {
    const raw = await this.request<{ task?: unknown; ops?: unknown[]; truncated?: boolean }>(
      `/api/v0/activity/panel/tasks/${encodeURIComponent(taskId)}`,
      { method: "GET" },
    );
    return {
      task: normalizeActivityLogTask(raw?.task),
      ops: Array.isArray(raw?.ops)
        ? raw.ops.map(normalizeActivityLogOp).filter((o): o is ActivityLogOp => o !== null)
        : [],
      truncated: raw?.truncated === true,
    };
  }

  async search(query: string): Promise<SearchResponse> {
    const trimmed = query.trim();
    if (!trimmed) {
      return { query: "", hits: [] };
    }
    const raw = await this.request<Record<string, unknown>>(
      `/api/v0/search?q=${encodeURIComponent(trimmed)}`,
      { method: "GET" },
    );
    const list = Array.isArray(raw.results) ? raw.results : Array.isArray(raw.hits) ? raw.hits : [];
    const hits: SearchHit[] = list.map((item, idx) => {
      const rec = asRecord(item);
      return {
        id: String(rec.id ?? idx),
        kind: String(rec.kind ?? rec.type ?? "message"),
        title: String(rec.title ?? rec.channelName ?? rec.botName ?? "Result"),
        snippet: String(rec.snippet ?? rec.content ?? rec.description ?? ""),
        channelId: typeof rec.channelId === "string" ? rec.channelId : null,
        botId: typeof rec.botId === "string" ? rec.botId : null,
        createdAt: typeof rec.createdAt === "string" ? rec.createdAt : null,
      };
    });
    return { query: trimmed, hits };
  }

  async pollEvents(
    after: string,
    waitMs = 25_000,
    signal?: AbortSignal,
  ): Promise<WireProductEvent[]> {
    const params = new URLSearchParams({
      after,
      waitMs: String(Math.min(Math.max(waitMs, 0), 25_000)),
    });
    const raw = await this.request<{ events?: WireProductEvent[] }>(
      `/api/v0/events/poll?${params.toString()}`,
      { method: "GET", signal },
    );
    return Array.isArray(raw.events) ? raw.events : [];
  }

  private normalizeChatMessage(raw: unknown, fallbackChannelId: string): ChatMessage {
    const rec = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
    const meta =
      rec.metadata && typeof rec.metadata === "object"
        ? (rec.metadata as Record<string, unknown>)
        : null;
    const rawAttachments =
      Array.isArray(rec.attachments) && rec.attachments.length > 0
        ? rec.attachments
        : Array.isArray(meta?.attachments) && meta.attachments.length > 0
          ? meta.attachments
          : meta?.attachment && typeof meta.attachment === "object" && !Array.isArray(meta.attachment)
            ? [meta.attachment]
            : [];
    const attachments = rawAttachments
      .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === "object"))
      .map((a) => {
        const ref = a.assetRef ?? a.asset_ref;
        const sha256 =
          [a.sha256, a.assetSha256, a.asset_sha256, a.assetId, a.asset_id].find(
            (value): value is string => typeof value === "string" && value.length > 0,
          ) ?? (typeof ref === "string" ? /^asset:([a-f0-9]{64})$/.exec(ref)?.[1] : undefined);
        return {
          id: String(a.id ?? sha256 ?? a.fileName ?? a.name ?? "att"),
          sha256,
          name: String(a.name ?? a.fileName ?? a.file_name ?? "attachment"),
          mimeType: String(a.mimeType ?? a.mime_type ?? "application/octet-stream"),
          byteSize: Number(a.byteSize ?? a.byte_size ?? 0),
          url:
            typeof a.url === "string"
              ? a.url
              : sha256
                ? `${this.baseUrl}/api/v0/assets/${encodeURIComponent(sha256)}`
                : undefined,
        };
      });

    const senderKindRaw = String(rec.senderKind ?? rec.sender_kind ?? "bot");
    const senderKind: ChatMessage["senderKind"] =
      senderKindRaw === "user" || senderKindRaw === "system" ? senderKindRaw : "bot";
    const rawSenderBotId = rec.senderBotId ?? rec.sender_bot_id;
    const senderBotId =
      typeof rawSenderBotId === "string" && rawSenderBotId.trim().length > 0
        ? rawSenderBotId
        : null;
    const rawBranchId = rec.branchId ?? rec.branch_id;
    const branchId =
      typeof rawBranchId === "string" && rawBranchId.trim().length > 0 ? rawBranchId : null;
    const rawSourceRunId = rec.sourceRunId ?? rec.source_run_id;
    const sourceRunId =
      typeof rawSourceRunId === "string" && rawSourceRunId.trim().length > 0
        ? rawSourceRunId
        : null;
    const msgId = String(rec.id ?? `msg-${Date.now()}`);
    const replyTo =
      (rec as { replyTo?: ChatMessage["replyTo"] }).replyTo ?? mapMetadataToReplyTo(meta);
    const existingCard = (rec as { card?: ChatInteractiveCard }).card;
    const mappedCard =
      existingCard ?? mapMetadataToInteractiveCard(meta, msgId, senderKind, senderBotId);
    const existingPresentation = (rec as { presentation?: PresentationPayload }).presentation;
    const mappedPresentation = existingPresentation ?? mapMetadataToPresentation(meta, senderKind);

    return {
      ...(rec as unknown as ChatMessage),
      id: msgId,
      channelId: String(rec.channelId ?? rec.channel_id ?? fallbackChannelId),
      senderKind,
      senderBotId,
      senderName: String(
        rec.senderName ?? rec.sender_name ?? rec.senderId ?? rec.sender_id ?? senderKind,
      ),
      content: String(rec.content ?? ""),
      createdAt: String(rec.createdAt ?? rec.created_at ?? new Date().toISOString()),
      nonce:
        typeof rec.nonce === "string"
          ? rec.nonce
          : typeof rec.clientId === "string"
            ? rec.clientId
            : typeof rec.client_id === "string"
              ? rec.client_id
              : undefined,
      branchId,
      sourceRunId,
      card: mappedCard,
      presentation: mappedPresentation,
      replyTo,
      attachments: attachments.length > 0 ? attachments : undefined,
    };
  }

  async getReplyPreview(
    channelId: string,
    after?: number,
    timeoutMs = 25_000,
    signal?: AbortSignal,
  ): Promise<ReplyPreviewSnapshot> {
    const params = new URLSearchParams();
    if (typeof after === "number") params.set("after", String(after));
    if (typeof timeoutMs === "number") params.set("timeout_ms", String(timeoutMs));
    const qs = params.toString();
    return this.request<ReplyPreviewSnapshot>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/reply-preview${qs ? `?${qs}` : ""}`,
      { method: "GET", signal },
    );
  }

  async pendingDesktopJobs(after?: number): Promise<{ cursor?: number; ids: string[] }> {
    const query = after == null ? "" : `?after=${after}`;
    return this.request(`/api/v0/desktop-jobs/pending${query}`, { method: "GET" });
  }

  async desktopRunner(runner: DesktopRunner): Promise<{ ids: string[]; assigned: string[] }> {
    return this.request("/api/v0/desktop-jobs/runner", {
      method: "POST",
      body: JSON.stringify(runner),
    });
  }

  async desktopJob(
    id: string,
    action: DesktopJobAction,
    receipt?: DesktopJobProof,
    bytes?: ArrayBuffer,
  ): Promise<DesktopJobResult> {
    return this.request<DesktopJobResult>(
      `/api/v0/channel-messages/${encodeURIComponent(id)}/desktop-job/${action}`,
      {
        method: "POST",
        headers: {
          "Content-Type":
            typeof receipt === "object" ? "application/json" : "application/octet-stream",
          ...(typeof receipt === "string" ? { "X-Job-Receipt": receipt } : {}),
        },
        body: typeof receipt === "object" ? JSON.stringify(receipt) : bytes,
      },
    );
  }

  async getChannelDetail(channelId: string): Promise<ChannelDetailSnapshot> {
    const raw = await this.request<ChannelDetailSnapshot & { messages?: unknown[] }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/history?limit=200`,
      { method: "GET" },
    );
    return {
      ...raw,
      channelId: raw.channelId || channelId,
      messages: Array.isArray(raw.messages)
        ? raw.messages.map((m) => this.normalizeChatMessage(m, channelId))
        : [],
    };
  }

  async createGroup(name: string, memberBotIds: string[]): Promise<string> {
    const { channel } = await this.request<{ channel: { id: string } }>("/api/v0/channels", {
      method: "POST",
      body: JSON.stringify({ name, memberBotIds }),
    });
    return channel.id;
  }

  async getGroupMemberBotIds(channelId: string, signal?: AbortSignal): Promise<string[]> {
    // The channel endpoint includes the ordered roster, unlike the history endpoint.
    const { members } = await this.request<{ members: { botId: string }[] }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}`,
      { method: "GET", signal },
    );
    return members.map(({ botId }) => botId);
  }

  async getChannelActivity(channelId: string): Promise<ChannelActivityRun[]> {
    const raw = await this.request<{ runs?: unknown[] }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/activity`,
      { method: "GET" },
    );
    if (!Array.isArray(raw?.runs)) return [];
    return raw.runs
      .filter((r): r is Record<string, unknown> => Boolean(r) && typeof r === "object")
      .map((r) => {
        const item =
          r.activity && typeof r.activity === "object"
            ? (r.activity as Record<string, unknown>)
            : null;
        return {
          runId: String(r.runId ?? ""),
          origin: typeof r.origin === "string" ? r.origin : undefined,
          routine: r.routine === true,
          botId: String(r.botId ?? ""),
          status: String(r.status ?? "running"),
          channelId: typeof r.channelId === "string" ? r.channelId : null,
          createdAt: String(r.createdAt ?? new Date().toISOString()),
          startedAt: typeof r.startedAt === "string" ? r.startedAt : null,
          committed: r.committed === true,
          activity: item
            ? {
                kind: String(item.kind ?? "tool"),
                status: typeof item.status === "string" ? item.status : null,
                toolName: typeof item.toolName === "string" ? item.toolName : null,
                createdAt: typeof item.createdAt === "string" ? item.createdAt : null,
              }
            : null,
        };
      });
  }

  async sendChannelMessage(
    channelId: string,
    content: string,
    replyToId?: string | null,
    options?: {
      clientId?: string;
      attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>;
      replyPreview?: ReplyQuoteSnapshot | null;
      delegationRecipientId?: string;
    },
  ): Promise<ChatMessage> {
    const metadata: Record<string, unknown> = {};
    if (isHostedWebMode()) metadata.clientPlatform = "web";
    if (options?.delegationRecipientId) metadata.delegationRecipientId = options.delegationRecipientId;
    if (replyToId) {
      metadata.replyToMessageId = replyToId;
      if (options?.replyPreview) {
        metadata.replyPreview = {
          senderName: options.replyPreview.senderName,
          excerpt: options.replyPreview.excerpt,
          ...(options.replyPreview.fullContent
            ? { fullContent: options.replyPreview.fullContent }
            : {}),
        };
      }
    }
    if (options?.attachments && options.attachments.length > 0) {
      metadata.attachments = options.attachments;
    }
    const effectiveContent = content.trim();

    const raw = await this.request<
      Record<string, unknown> | { message: Record<string, unknown>; duplicate?: boolean }
    >(`/api/v0/channels/${encodeURIComponent(channelId)}/messages`, {
      method: "POST",
      body: JSON.stringify({
        content: effectiveContent,
        clientId: options?.clientId ?? `msg-${Date.now()}`,
        metadata: Object.keys(metadata).length > 0 ? metadata : undefined,
      }),
    });
    const unwrapped =
      raw && typeof raw === "object" && "message" in raw && raw.message ? raw.message : raw;
    return this.normalizeChatMessage(unwrapped, channelId);
  }

  async toggleMessageReaction(messageId: string, emoji: string): Promise<ChatMessage> {
    const raw = await this.request<
      Record<string, unknown> | { message: Record<string, unknown> }
    >(`/api/v0/channel-messages/${encodeURIComponent(messageId)}/reaction`, {
      method: "POST",
      body: JSON.stringify({ emoji }),
    });
    const unwrapped =
      raw && typeof raw === "object" && "message" in raw && raw.message ? raw.message : raw;
    return this.normalizeChatMessage(unwrapped, "");
  }

  /**
   * Streams raw binary bytes to `POST /api/v0/assets` with `Content-Type` and
   * percent-encoded `x-file-name` header, matching `crates/botseat-server/src/assets/http.rs`.
   */
  async uploadAsset(
    fileName: string,
    mimeType: string,
    bytes: Uint8Array,
  ): Promise<UploadedAssetMeta> {
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);

    const headers: Record<string, string> = {
      Accept: "application/json",
      "Content-Type": mimeType || "application/octet-stream",
      "x-file-name": encodeURIComponent(fileName),
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }

    const res = await this.fetchImpl(`${this.baseUrl}/api/v0/assets`, {
      method: "POST",
      headers,
      body: copy,
    });
    if (res.status === 401) {
      this.onUnauthorized?.();
      throw new BotSeatApiError({ status: 401, code: "unauthorized", message: "Session expired" });
    }
    if (!res.ok) {
      throw new BotSeatApiError({
        status: res.status,
        code: `http_${res.status}`,
        message: `Asset upload failed (${res.status})`,
      });
    }
    const meta = (await res.json()) as UploadedAssetMeta;
    return {
      ...meta,
      url: meta.url ?? `${this.baseUrl}/api/v0/assets/${encodeURIComponent(meta.sha256)}`,
    };
  }

  async saveHtmlToLibrary(
    fileName: string,
    html: string,
  ): Promise<{ sha256: string; fileName: string }> {
    const bytes = new TextEncoder().encode(html);
    const meta = await this.uploadAsset(fileName, "text/html", bytes);
    const clientRequestId =
      typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
        ? crypto.randomUUID()
        : `html-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
    await this.request<unknown>("/api/v0/library/files", {
      method: "POST",
      body: JSON.stringify({
        clientRequestId,
        attachments: [
          {
            sha256: meta.sha256,
            fileName: meta.fileName ?? fileName,
            mimeType: "text/html",
            byteSize: meta.byteSize,
          },
        ],
      }),
    });
    return { sha256: meta.sha256, fileName: meta.fileName ?? fileName };
  }

  async downloadAsset(sha256OrUrl: string, options?: { refresh?: boolean }): Promise<Uint8Array> {
    const url =
      sha256OrUrl.startsWith("http://") || sha256OrUrl.startsWith("https://")
        ? sha256OrUrl
        : sha256OrUrl.startsWith("/")
          ? `${this.baseUrl}${sha256OrUrl}`
          : `${this.baseUrl}/api/v0/assets/${encodeURIComponent(sha256OrUrl)}`;
    const base = new URL(this.baseUrl || "/", globalThis.location?.href ?? "http://localhost");
    const target = new URL(url, base);
    if (target.origin !== base.origin || target.username || target.password) {
      throw new BotSeatApiError({
        status: 403,
        code: "untrusted_asset_url",
        message: "Invalid attachment origin",
      });
    }
    const headers: Record<string, string> = {};
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    const res = await this.fetchImpl(target.href, {
      method: "GET",
      headers,
      redirect: "error",
      credentials: "include",
      ...(options?.refresh ? { cache: "no-store" } : {}),
    });
    if (res.status === 401) {
      this.onUnauthorized?.();
      throw new BotSeatApiError({ status: 401, code: "unauthorized", message: "Session expired" });
    }
    if (!res.ok) {
      throw new BotSeatApiError({
        status: res.status,
        code: `http_${res.status}`,
        message: `Asset download failed (${res.status})`,
      });
    }
    return new Uint8Array(await res.arrayBuffer());
  }

  /**
   * Uploads recorded audio via `multipart/form-data` (`file` field carrying real extension
   * `voice.webm` / `voice.m4a` and MIME type) to `POST /api/v0/transcriptions`,
   * matching `crates/botseat-server/src/model_gateway/transcription.rs`.
   */
  async transcribeAudio(
    audioBytes: Uint8Array,
    mimeType: string,
    signal?: AbortSignal,
  ): Promise<{ text: string }> {
    const resolvedMime = mimeType || "audio/webm";
    const ext = resolvedMime.includes("mp4") || resolvedMime.includes("m4a") ? "m4a" : "webm";
    const copy = new Uint8Array(audioBytes.byteLength);
    copy.set(audioBytes);
    const form = new FormData();
    form.append("file", new Blob([copy], { type: resolvedMime }), `voice.${ext}`);

    const headers: Record<string, string> = {
      Accept: "application/json",
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    const res = await this.fetchImpl(`${this.baseUrl}/api/v0/transcriptions`, {
      method: "POST",
      headers,
      body: form,
      signal,
    });
    if (res.status === 401) {
      this.onUnauthorized?.();
      throw new BotSeatApiError({ status: 401, code: "unauthorized", message: "Session expired" });
    }
    if (!res.ok) {
      let msg = `Transcription failed (${res.status})`;
      try {
        const errBody = (await res.json()) as { error?: { message?: string } };
        if (errBody?.error?.message) msg = errBody.error.message;
      } catch {
        // ignore non-JSON body
      }
      throw new BotSeatApiError({
        status: res.status,
        code: `http_${res.status}`,
        message: msg,
      });
    }
    const data = (await res.json()) as { text?: string };
    return { text: String(data.text ?? "") };
  }

  async cancelRun(runId: string): Promise<ChatStopResult> {
    return this.request(`/api/v0/runs/${encodeURIComponent(runId)}/cancel`, { method: "POST" });
  }

  async stopChannelRound(channelId: string, expectedRunIds: string[]): Promise<ChatStopResult> {
    return this.request(`/api/v0/channels/${encodeURIComponent(channelId)}/round/stop`, {
      method: "POST",
      body: JSON.stringify({ expectedRunIds }),
    });
  }

  async stopChannelBranch(channelId: string, branchId: string): Promise<void> {
    await this.request<unknown>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/branches/${encodeURIComponent(branchId)}/stop`,
      { method: "POST" },
    );
  }

  async answerQuestion(
    channelId: string,
    messageId: string,
    value: string | string[],
  ): Promise<ChannelDetailSnapshot> {
    await this.request<unknown>(this.channelMessageEndpoint(messageId, "widget-response"), {
      method: "POST",
      body: JSON.stringify({ value }),
    });
    return this.getChannelDetail(channelId);
  }

  async dismissQuestion(channelId: string, messageId: string): Promise<ChannelDetailSnapshot> {
    await this.request<unknown>(this.channelMessageEndpoint(messageId, "widget-dismiss"), {
      method: "POST",
    });
    return this.getChannelDetail(channelId);
  }

  async actOnComputerHandoff(
    channelId: string,
    messageId: string,
    botId: string,
    action: "takeover" | "complete" | "skip",
  ): Promise<ChannelDetailSnapshot> {
    await this.request<unknown>(this.channelMessageEndpoint(messageId, "computer-handoff"), {
      method: "POST",
      body: JSON.stringify({ action, botId }),
    });
    return this.getChannelDetail(channelId);
  }

  async submitUserForm(
    channelId: string,
    messageId: string,
    values: Record<string, unknown>,
    driverReceipt?: unknown,
  ): Promise<ChannelDetailSnapshot> {
    const body: Record<string, unknown> = { values };
    if (driverReceipt !== undefined) {
      body.driverReceipt = driverReceipt;
    }
    await this.request<unknown>(
      `/api/v0/channel-messages/${encodeURIComponent(messageId)}/user-form`,
      { method: "POST", body: JSON.stringify(body) },
    );
    return this.getChannelDetail(channelId);
  }

  async actOnExternalDraft(
    channelId: string,
    messageId: string,
    action: "save" | "send" | "cancel" | "refresh" | "approval",
    draft?: ExternalDraftContent,
  ): Promise<{ detail: ChannelDetailSnapshot; cardState?: ExternalDraftCardState }> {
    const body: Record<string, unknown> = { action };
    if (draft !== undefined) {
      body.draft = draft;
    }
    const resp = await this.request<{ cardState?: ExternalDraftCardState }>(
      `/api/v0/channel-messages/${encodeURIComponent(messageId)}/external-draft`,
      { method: "POST", body: JSON.stringify(body) },
    );
    const detail = await this.getChannelDetail(channelId);
    return { detail, cardState: resp?.cardState };
  }

  async actOnIMessageSend(
    channelId: string,
    messageId: string,
    action: "send" | "allow" | "cancel" | "refresh",
  ): Promise<{ detail: ChannelDetailSnapshot; cardState?: string; sendError?: string | null }> {
    const resp = await this.request<{
      message?: { metadata?: Record<string, unknown> };
    }>(`/api/v0/channel-messages/${encodeURIComponent(messageId)}/imessage-send`, {
      method: "POST",
      body: JSON.stringify({ action }),
    });
    const detail = await this.getChannelDetail(channelId);
    const meta = resp?.message?.metadata;
    return {
      detail,
      cardState: typeof meta?.cardState === "string" ? meta.cardState : undefined,
      sendError: typeof meta?.sendError === "string" ? meta.sendError : null,
    };
  }

  async getMachineMessagesSettings(
    machineId: string,
  ): Promise<import("./types").MachineMessagesSettingsView> {
    return this.request<import("./types").MachineMessagesSettingsView>(
      `/api/v0/machines/${encodeURIComponent(machineId)}/messages`,
    );
  }

  async updateMachineMessagesSettings(
    machineId: string,
    patch: { sendWithoutAsking?: boolean; removeRecipient?: string },
  ): Promise<import("./types").MachineMessagesSettingsView> {
    return this.request<import("./types").MachineMessagesSettingsView>(
      `/api/v0/machines/${encodeURIComponent(machineId)}/messages`,
      {
        method: "PATCH",
        body: JSON.stringify(patch),
      },
    );
  }

  async submitChannelSecret(
    channelId: string,
    messageId: string,
    payload: { name: string; value: string; botId?: string | null; protected?: boolean },
  ): Promise<ChannelDetailSnapshot> {
    await this.request<unknown>(
      `/api/v0/channel-messages/${encodeURIComponent(messageId)}/secret`,
      {
        method: "POST",
        body: JSON.stringify({
          name: payload.name,
          value: payload.value,
          botId: payload.botId ?? undefined,
          protected: payload.protected ?? true,
        }),
      },
    );
    return this.getChannelDetail(channelId);
  }

  async mutateSharedTemplate(
    messageId: string,
    action: BotTemplateMutationAction,
    clientId?: string,
  ): Promise<BotTemplateMutationResult> {
    const body: Record<string, unknown> = { action };
    if (clientId) {
      body.clientId = clientId;
    }
    return this.request<BotTemplateMutationResult>(
      `/api/v0/channel-messages/${encodeURIComponent(messageId)}/bot-template`,
      {
        method: "POST",
        body: JSON.stringify(body),
      },
    );
  }

  async getSharedTemplateRecipe(messageId: string): Promise<BotTemplateRecipe> {
    const raw = await this.request<{ recipe?: BotTemplateRecipe } | BotTemplateRecipe>(
      `/api/v0/channel-messages/${encodeURIComponent(messageId)}/bot-template/recipe`,
    );
    if (raw && typeof raw === "object" && "recipe" in raw && raw.recipe) {
      return raw.recipe;
    }
    return raw as BotTemplateRecipe;
  }

  private async outcomePages<T>(path: string, params: Record<string, string> = {}): Promise<T[]> {
    const rows: T[] = [];
    let cursor: string | null = null;
    do {
      const query = new URLSearchParams({ ...params, limit: "100" });
      if (cursor) query.set("cursor", cursor);
      const page: { items: T[]; nextCursor?: string } = await this.request(path + "?" + query);
      rows.push(...page.items);
      cursor = page.nextCursor ?? null;
    } while (cursor);
    return rows;
  }

  async listOutcomes(): Promise<OutcomeRecord[]> {
    const rows = await this.outcomePages<OutcomeWire>("/api/v0/outcomes", { includeArchived: "true" });
    return Promise.all(rows.map(async (row) => {
      const summary = outcomeRecord(row);
      // Older summaries counted all unfinished human work. Check only ambiguous
      // rows and keep a failed lookup from hiding a possible owner action.
      if (
        row.kind !== "standard" || row.status !== "human_action_pending" ||
        row.pendingContractRevision || row.actionableHumanCount != null || row.workItems?.length
      ) return summary;
      const detail = await this.getOutcome(row.id).catch(() => null);
      return detail ? reconcileHumanSummary(summary, detail) : summary;
    }));
  }

  async getOutcome(id: string): Promise<OutcomeRecord> {
    const base = "/api/v0/outcomes/" + encodeURIComponent(id);
    let raw = await this.request<OutcomeWire>(base);
    // Older servers do not embed the awaiting proposal; fetch it so approval targets it.
    if (
      raw.pendingContractRevision === undefined &&
      raw.revisionsCount &&
      raw.revisionsCount > (raw.contractRevision?.revision ?? 0)
    ) {
      const { revision, criteria } = await this.request<{
        revision: { id: string; revision: number; status: string; goal_statement: string; deliverables?: unknown };
        criteria: OutcomeWire["criteria"];
      }>(base + "/revisions/" + raw.revisionsCount);
      if (revision.status === "pending_approval")
        raw = {
          ...raw,
          pendingContractRevision: revision.revision,
          proposal: {
            id: revision.id,
            revision: revision.revision,
            status: revision.status,
            goalStatement: revision.goal_statement,
            deliverables: revision.deliverables,
            criteria,
          },
        };
    }
    // Older servers do not report planning failure or prereview; derive them from the thread
    // without letting an unavailable thread block the core detail.
    if (raw.kind === "standard" && raw.planningFailed === undefined) {
      const thread = await this.request<OutcomeThread>(base + "/thread").catch(() => null);
      if (thread) {
        const latest = thread.plannerTurns.at(-1)?.status;
        raw.planningFailed = raw.status === "draft" && latest === "failed";
        raw.planningActive = latest === "queued" || latest === "running";
        const revId = raw.contractRevision?.id;
        raw.prereviewTurnId = revId
          ? [...thread.reviewerTurns]
              .reverse()
              .find((turn) => turn.purpose === "review" && turn.payload?.contractRevisionId === revId)
              ?.id
          : undefined;
      }
    }
    const item = outcomeRecord(raw);
    await Promise.all(
      item.workItems.map(async (work) => {
        if (
          work.kind !== "human_action" ||
          !raw.workItems?.some((w) => w.id === work.id && ["submitted", "review_pending"].includes(w.status))
        )
          return;
        const detail = await this.request<{
          receipts: Array<{
            id: string;
            status: string;
            sequence: number;
            payload: { text?: string; comment?: string };
          }>;
        }>(`/api/v0/work-items/${encodeURIComponent(work.id)}`);
        const receipt = detail.receipts
          .filter((r) => r.status === "submitted")
          .sort((a, b) => b.sequence - a.sequence)[0];
        work.pendingReceiptId = receipt?.id;
        work.receipt = receipt?.payload.text ?? receipt?.payload.comment;
      }),
    );
    return resolveHumanAttention(item);
  }

  async getOutcomeBrief(id: string) {
    return this.request<OutcomeBrief>("/api/v0/outcomes/" + encodeURIComponent(id) + "/brief");
  }

  async getOutcomeRevisions(id: string) {
    const data = await this.request<{ revisions: RevisionEntry[] }>(
      "/api/v0/outcomes/" + encodeURIComponent(id) + "/revisions",
    );
    return data.revisions;
  }

  async getOutcomeHistory(item: OutcomeRecord) {
    const thread = await this.request<OutcomeThread>(
      "/api/v0/outcomes/" + encodeURIComponent(item.id) + "/thread",
    );
    return { plannerTurns: thread.plannerTurns };
  }

  private async submitOutcome(path: string, body: object, method = "POST") {
    await this.request("/api/v0/" + path, {
      method,
      body: JSON.stringify({ ...body, clientRequestId: crypto.randomUUID() }),
    });
  }

  async writeOutcome(item: OutcomeWire, { path, ...body }: OutcomeCommand) {
    await this.submitOutcome(
      "outcomes/" + encodeURIComponent(item.id) + "/" + path,
      { ...body, expectedRevision: item.revision },
      path.endsWith("/schedule") ? "PUT" : "POST",
    );
    return this.getOutcome(item.id);
  }

  async createOutcomeIntake(
    intent: string,
    _ownerBotName: string,
    attachments?: Array<{ sha256: string; fileName: string; mimeType: string; byteSize: number }>,
    options?: {
      botId?: string | null;
      botSpecified?: boolean;
      clientRequestId?: string;
      kind?: "auto" | "standard" | "todo";
    },
  ): Promise<OutcomeRecord> {
    const clientRequestId =
      options?.clientRequestId ?? `intake-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    const kind = options?.kind ?? "auto";
    const input =
      kind === "auto"
        ? {
            text: intent,
            timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
            botSpecified: options?.botSpecified,
          }
        : {
            kind,
            title: Array.from(intent.split("\n")[0]).slice(0, 200).join(""),
            description: intent,
          };
    const resolvedBotId = isUuidLike(options?.botId) ? options.botId : undefined;
    const created = await this.request<OutcomeWire>(
      kind === "auto" ? "/api/v0/outcomes/intake" : "/api/v0/outcomes",
      {
        method: "POST",
        body: JSON.stringify({
          ...input,
          botId: resolvedBotId,
          clientRequestId,
          attachments: attachments?.length ? attachments : undefined,
        }),
      },
    );
    return outcomeRecord(created);
  }

  async approveOutcomeContract(outcomeId: string, item?: OutcomeRecord, confirmationText?: string) {
    // Approve exactly the proposal the caller inspected. A verified detail is used as is; an
    // unverified detail fails without reloading; a list row is reloaded and must still
    // resolve to the version it showed. Never switch silently to another version.
    let current = item;
    if (!current || approvalTarget(current) === null) {
      if (current && isDetailSnapshot(current))
        throw new Error("Contract proposal could not be verified; reload before approving");
      current = await this.getOutcome(outcomeId);
      const intended = item && intendedRevision(item);
      if (item && intended !== undefined && approvalTarget(current) !== intended)
        throw new Error("Contract proposal changed; review the latest version before approving");
    }
    const target = approvalTarget(current);
    if (target === null) throw new Error("No verified contract proposal awaits approval");
    await this.submitOutcome(
      "outcomes/" + encodeURIComponent(outcomeId) + "/revisions/" + target + "/approve",
      {
        confirmationText: confirmationText || current.title,
        expectedRevision: current.raw?.revision,
      },
    );
    return this.getOutcome(outcomeId);
  }

  async updateOutcomeDueDate(outcomeId: string, dueDate: string) {
    await this.submitOutcome(
      "outcomes/" + encodeURIComponent(outcomeId) + "/due",
      {
        dueAt: dueDate ? new Date(dueDate + "T23:59:59").toISOString() : null,
      },
      "PUT",
    );
    return this.getOutcome(outcomeId);
  }

  async updateHumanAction(
    outcomeId: string,
    workItemId: string,
    action: "start" | "pause" | "complete",
    receipt?: string,
    contractVersion?: number,
  ) {
    await this.submitOutcome(
      "work-items/" +
        encodeURIComponent(workItemId) +
        "/" +
        (action === "complete" ? "receipts" : action),
      {
        expectedContractRevision:
          contractVersion ?? (await this.getOutcome(outcomeId)).contractVersion,
        text: receipt,
        autoAccept: action === "complete" ? true : undefined,
      },
    );
    return this.getOutcome(outcomeId);
  }

  async decideHumanReceipt(
    outcomeId: string,
    workItemId: string,
    receiptId: string,
    decision: "accept" | "reject",
  ) {
    await this.submitOutcome(
      `work-items/${encodeURIComponent(workItemId)}/receipts/${encodeURIComponent(receiptId)}/decide`,
      { decision },
    );
    return this.getOutcome(outcomeId);
  }

  async decideOutcomeAcceptance(
    outcomeId: string,
    decision: "accept" | "rework",
    reason?: string,
    revision?: number,
    confirmedCriterionIds?: string[],
  ) {
    await this.submitOutcome("outcomes/" + encodeURIComponent(outcomeId) + "/acceptance", {
      decision: decision === "accept" ? "approve" : "reject",
      confirmedCriterionIds: decision === "accept" && confirmedCriterionIds?.length ? confirmedCriterionIds : undefined,
      reason,
      expectedRevision: revision ?? (await this.getOutcome(outcomeId)).raw?.revision,
    });
    return this.getOutcome(outcomeId);
  }

  listOutcomeInbox() {
    return this.outcomePages<InboxItem>("/api/v0/outcome-inbox", { status: "all" });
  }

  async listDecisions(): Promise<OutcomeDecision[]> {
    const rows = (await this.listOutcomeInbox()).filter((row) => row.decisionId);
    const decisions: OutcomeDecision[] = [];
    for (const id of new Set(rows.map((r) => r.outcomeId))) {
      const raw = await this.request<OutcomeWire>("/api/v0/outcomes/" + encodeURIComponent(id));
      for (const row of rows.filter((r) => r.outcomeId === id)) {
        const decision = inboxDecision(row, raw);
        if (decision) decisions.push(decision);
      }
    }
    return decisions;
  }

  async resolveDecision(
    decisionId: string,
    selectedOptions: string[],
    note?: string,
    current?: OutcomeDecision,
  ): Promise<OutcomeDecision> {
    const item = current ?? (await this.listDecisions()).find((d) => d.id === decisionId);
    const optionId = item?.optionIds?.[item.options.indexOf(selectedOptions[0])];
    if (!item || !optionId) throw new Error("Decision option unavailable");
    await this.submitOutcome("decisions/" + encodeURIComponent(decisionId) + "/resolve", {
      optionId,
      customText: note,
      expectedContractRevision: item.contractRevision,
    });
    return { ...item, status: "resolved", selectedOptions, note };
  }

  async withdrawDecision(decisionId: string, current?: OutcomeDecision): Promise<OutcomeDecision> {
    const item = current ?? (await this.listDecisions()).find((d) => d.id === decisionId);
    if (!item) throw new Error("Decision unavailable");
    await this.submitOutcome("decisions/" + encodeURIComponent(decisionId) + "/withdraw", {});
    return { ...item, status: "withdrawn" };
  }

  async listRoutines(
    bots?: BotSummary[],
  ): Promise<{ routines: RoutineRecord[]; calendar: CalendarFeedConfig | null }> {
    const roster = bots ?? (await this.getClientBootstrap()).bots;
    const routines: RoutineRecord[] = [];
    for (const bot of roster) {
      const list = await this.listBotRoutines(bot.id);
      for (const r of list)
        routines.push({
          id: r.id,
          name: r.name,
          botId: bot.id,
          botName: bot.name,
          enabled: r.enabled,
          triggerKind: r.scheduleKind,
          scheduleExpr:
            r.cronExpressions.join(", ") || (r.intervalSeconds ? r.intervalSeconds + "s" : "—"),
          lastRunAt: "—",
          history: [],
        });
    }
    return { routines, calendar: null };
  }

  listBotRoutines(botId: string) {
    return this.inspectorRoutines("bots", botId);
  }

  listGroupRoutines(channelId: string) {
    return this.inspectorRoutines("channels", channelId);
  }

  private async inspectorRoutines(scope: "bots" | "channels", id: string): Promise<BotRoutine[]> {
    const raw = await this.request<{ routines?: Array<Record<string, unknown>> }>(
      `/api/v0/${scope}/${encodeURIComponent(id)}/routines`,
      { method: "GET" },
    );
    return (raw?.routines ?? []).map((r) => {
      const rawTrigger = r.trigger_config ?? r.triggerConfig;
      const triggerConfig =
        rawTrigger && typeof rawTrigger === "object" && !Array.isArray(rawTrigger)
          ? (rawTrigger as Record<string, unknown>)
          : null;
      const config = (triggerConfig ?? {}) as { schedules?: unknown };
      const schedules = Array.isArray(config.schedules)
        ? config.schedules.filter((x): x is string => typeof x === "string")
        : [];
      const kind = String(r.schedule_kind ?? "cron");
      return {
        id: String(r.id),
        name: String(r.name ?? ""),
        scheduleKind: kind === "interval" || kind === "event" ? kind : "cron",
        cronExpressions:
          schedules.length > 0
            ? schedules
            : typeof r.cron_expression === "string"
              ? [r.cron_expression]
              : [],
        intervalSeconds: typeof r.interval_seconds === "number" ? r.interval_seconds : null,
        triggerConfig,
        enabled: r.enabled !== false,
        nextRunAt: typeof r.next_run_at === "string" ? r.next_run_at : null,
      };
    });
  }

  async toggleRoutine(
    routineId: string,
    enabled: boolean,
    current?: RoutineRecord,
  ): Promise<RoutineRecord> {
    const row = current ?? (await this.listRoutines()).routines.find((r) => r.id === routineId);
    if (!row) throw new Error("Routine unavailable");
    await this.request(
      `/api/v0/routines/${encodeURIComponent(routineId)}/${enabled ? "resume" : "pause"}`,
      { method: "POST" },
    );
    return { ...row, enabled };
  }

  async testRunRoutine(routineId: string, current?: RoutineRecord): Promise<RoutineRecord> {
    const row = current ?? (await this.listRoutines()).routines.find((r) => r.id === routineId);
    if (!row) throw new Error("Routine unavailable");
    await this.request(`/api/v0/routines/${encodeURIComponent(routineId)}/test`, {
      method: "POST",
    });
    return { ...row, lastStatus: "running" };
  }

  async listGroupLibrary(channelId: string): Promise<LibraryItem[]> {
    const raw = await this.request<{ items: ServerLibraryEntryRaw[] }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/library`,
      { method: "GET" },
    );
    return raw.items.map(normalizeServerLibraryEntry);
  }

  async listLibrary(botId?: string): Promise<LibraryItem[]> {
    const botParam = botId ? `&botId=${encodeURIComponent(botId)}` : "";
    const [activeRes, archivedRes, trashRes] = await Promise.all([
      this.request<{ items?: ServerLibraryEntryRaw[] }>(
        `/api/v0/library/entries?scope=all&limit=100${botParam}`,
        { method: "GET" },
      ),
      this.request<{ items?: ServerLibraryEntryRaw[] }>(
        `/api/v0/library/entries?scope=archived&limit=100${botParam}`,
        { method: "GET" },
      ),
      this.request<{ items?: ServerLibraryEntryRaw[] }>(
        `/api/v0/library/entries?scope=trash&limit=100${botParam}`,
        { method: "GET" },
      ),
    ]);
    const merged = [
      ...(activeRes.items ?? []),
      ...(archivedRes.items ?? []),
      ...(trashRes.items ?? []),
    ];
    const byId = new Map<string, LibraryItem>();
    for (const raw of merged) {
      const item = normalizeServerLibraryEntry(raw);
      byId.set(item.id, item);
    }
    return Array.from(byId.values());
  }

  async listLibraryEntries(params: LibraryListParams = {}): Promise<LibraryListResponse> {
    const sp = new URLSearchParams();
    if (params.scope) sp.set("scope", params.scope);
    if (params.tags && params.tags.length > 0) sp.set("tags", params.tags.join(","));
    if (params.q && params.q.trim()) sp.set("q", params.q.trim());
    if (params.botId) sp.set("botId", params.botId);
    if (params.outcomeId) sp.set("outcomeId", params.outcomeId);
    if (params.includeChildOutcomes) sp.set("includeChildOutcomes", "true");
    if (params.sort) sp.set("sort", params.sort);
    if (params.cursor) sp.set("cursor", params.cursor);
    if (typeof params.limit === "number") sp.set("limit", String(params.limit));
    const qs = sp.toString();
    const raw = await this.request<{
      items?: ServerLibraryEntryRaw[];
      nextCursor?: string | null;
      facets?: Array<{ key?: string; tag?: string; kind?: string; count?: number }>;
      scopeCounts?: Partial<LibraryScopeCounts> & {
        user_sent?: number;
        bot_sent?: number;
      };
      hiddenBotIds?: string[];
    }>(`/api/v0/library/entries${qs ? `?${qs}` : ""}`, {
      method: "GET",
      signal: params.signal,
    });
    const sc = raw.scopeCounts ?? {};
    const facets: LibraryTagFacetView[] = (raw.facets ?? [])
      .map((f) => {
        const key = String(f.key ?? f.tag ?? "");
        return {
          key,
          kind: (f.kind === "system" || key.startsWith("sys:") ? "system" : "custom") as
            "system" | "custom",
          count: typeof f.count === "number" ? f.count : 0,
        };
      })
      .filter((f) => f.key.length > 0);
    return {
      items: (raw.items ?? []).map(normalizeServerLibraryEntryView),
      nextCursor: raw.nextCursor ?? null,
      facets,
      scopeCounts: {
        all: typeof sc.all === "number" ? sc.all : 0,
        notes: typeof sc.notes === "number" ? sc.notes : 0,
        userSent: typeof sc.userSent === "number" ? sc.userSent : (sc.user_sent ?? 0),
        botSent: typeof sc.botSent === "number" ? sc.botSent : (sc.bot_sent ?? 0),
        archived: typeof sc.archived === "number" ? sc.archived : 0,
        trash: typeof sc.trash === "number" ? sc.trash : 0,
      },
      hiddenBotIds: Array.isArray(raw.hiddenBotIds) ? raw.hiddenBotIds : undefined,
    };
  }

  async listLibraryRecent(limit = 15): Promise<LibraryRecentResponse> {
    const raw = await this.request<{
      items?: ServerLibraryEntryRaw[];
      total?: number;
    }>(`/api/v0/library/entries/recent?limit=${encodeURIComponent(String(limit))}`, {
      method: "GET",
    });
    const items = (raw.items ?? []).map(normalizeServerLibraryEntryView);
    return {
      items,
      total: typeof raw.total === "number" ? raw.total : items.length,
    };
  }

  async updateLibraryPreferences(hiddenBotIds: string[]): Promise<LibraryPreferencesView> {
    const raw = await this.request<{ hiddenBotIds?: string[] }>("/api/v0/library/preferences", {
      method: "PUT",
      body: JSON.stringify({ hiddenBotIds }),
    });
    return {
      hiddenBotIds: Array.isArray(raw.hiddenBotIds) ? raw.hiddenBotIds : [],
    };
  }

  async markLibraryEntryOpened(entryId: string): Promise<{ ok: true; lastOpenedAt: string }> {
    const raw = await this.request<{ ok?: boolean; lastOpenedAt?: string }>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/open`,
      { method: "POST" },
    );
    return {
      ok: true,
      lastOpenedAt: raw.lastOpenedAt ?? new Date().toISOString(),
    };
  }

  async updateLibraryEntryTags(
    entryId: string,
    tags: string[],
    expectedRevision?: number,
  ): Promise<LibraryEntryView> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}`,
      {
        method: "PATCH",
        body: JSON.stringify({
          tags,
          expectedRevision,
          clientRequestId: `lib-tags-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
        }),
      },
    );
    return normalizeServerLibraryEntryView(raw);
  }

  async setLibraryEntryPinned(entryId: string, pinned: boolean): Promise<LibraryEntryView> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/pin`,
      { method: "POST", body: JSON.stringify({ pinned }) },
    );
    return normalizeServerLibraryEntryView(raw);
  }

  async trashLibraryEntry(entryId: string): Promise<LibraryEntryView> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/trash`,
      {
        method: "POST",
        body: JSON.stringify({
          clientRequestId: `lib-trash-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
        }),
      },
    );
    return normalizeServerLibraryEntryView(raw);
  }

  async restoreLibraryEntry(entryId: string): Promise<LibraryEntryView> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/restore`,
      {
        method: "POST",
        body: JSON.stringify({
          clientRequestId: `lib-restore-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
        }),
      },
    );
    return normalizeServerLibraryEntryView(raw);
  }

  async deleteLibraryEntryPermanently(entryId: string): Promise<{ deleted: true }> {
    await this.request<{ deleted?: boolean }>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}`,
      { method: "DELETE" },
    );
    return { deleted: true };
  }

  async emptyLibraryTrash(): Promise<{ deletedEntries: number }> {
    const res = await this.request<{ ok?: boolean; deletedEntries?: number }>(
      `/api/v0/library/trash`,
      { method: "DELETE" },
    );
    return { deletedEntries: typeof res.deletedEntries === "number" ? res.deletedEntries : 0 };
  }

  async addLibraryEntryLink(entryId: string, outcomeId: string): Promise<LibraryEntryView> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/links`,
      { method: "POST", body: JSON.stringify({ outcomeId }) },
    );
    return normalizeServerLibraryEntryView(raw);
  }

  async removeLibraryEntryLink(
    entryId: string,
    outcomeId: string,
  ): Promise<{ removed: boolean; entry: LibraryEntryView }> {
    const raw = await this.request<{ removed?: boolean; entry: ServerLibraryEntryRaw }>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/links/${encodeURIComponent(outcomeId)}`,
      { method: "DELETE" },
    );
    return {
      removed: Boolean(raw.removed),
      entry: normalizeServerLibraryEntryView(raw.entry),
    };
  }

  async materializeLibraryEntry(entryId: string): Promise<LibraryEntryView> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/materialize`,
      { method: "POST" },
    );
    return normalizeServerLibraryEntryView(raw);
  }

  async createLibraryNote(title: string, description?: string): Promise<{ id: string }> {
    const raw = await this.request<{ id?: string; outcome?: { id?: string } }>("/api/v0/outcomes", {
      method: "POST",
      body: JSON.stringify({
        kind: "note",
        title: title.trim(),
        description: description?.trim() || undefined,
        clientRequestId: `lib-note-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
      }),
    });
    return { id: String(raw.id ?? raw.outcome?.id ?? "") };
  }

  async getLibraryEntry(entryId: string): Promise<LibraryEntryView> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}`,
      { method: "GET" },
    );
    return normalizeServerLibraryEntryView(raw);
  }

  async updateLibraryNote(
    outcomeId: string,
    patch: {
      title: string;
      description: string;
      tags?: string[];
      syncToMemory?: boolean;
      expectedRevision: number;
    },
  ): Promise<OutcomeRecord> {
    const raw = await this.request<OutcomeWire>(
      `/api/v0/outcomes/${encodeURIComponent(outcomeId)}`,
      {
        method: "PATCH",
        body: JSON.stringify({
          title: patch.title.trim(),
          description: patch.description,
          tags: patch.tags,
          syncToMemory: patch.syncToMemory,
          expectedRevision: patch.expectedRevision,
          clientRequestId: `lib-note-save-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`,
        }),
      },
    );
    return outcomeRecord(raw);
  }

  async mentionBotFromLibraryNote(
    entryId: string,
    input: { targetBotId: string; prompt?: string; selectedText?: string },
  ): Promise<LibraryNoteMentionBotResult> {
    const raw = await this.request<LibraryNoteMentionBotResult>(
      `/api/v0/library/entries/${encodeURIComponent(entryId)}/mention-bot`,
      {
        method: "POST",
        body: JSON.stringify({
          targetBotId: input.targetBotId,
          prompt: input.prompt?.trim() || undefined,
          selectedText: input.selectedText?.trim() || undefined,
        }),
      },
    );
    return {
      ok: Boolean(raw.ok),
      channelId: String(raw.channelId ?? ""),
      messageId: String(raw.messageId ?? ""),
      targetBotId: String(raw.targetBotId ?? input.targetBotId),
      botName: String(raw.botName ?? ""),
    };
  }

  async generateLibraryNoteTodos(
    entryId: string,
    input: {
      mode: "direct" | "ai";
      items?: LibraryNoteTodoDraft[];
      botId?: string;
      dryRun?: boolean;
      clientRequestId?: string;
    },
  ): Promise<LibraryNoteGenerateTodosResult> {
    const raw = await this.request<{
      mode: "direct" | "ai";
      extractionSource: "direct" | "ai" | "heuristic_fallback";
      created?: Array<{ id?: string; title?: string; kind?: string; status?: string }>;
      drafts?: LibraryNoteTodoDraft[];
      entry: ServerLibraryEntryRaw;
    }>(`/api/v0/library/entries/${encodeURIComponent(entryId)}/todos`, {
      method: "POST",
      body: JSON.stringify({
        mode: input.mode,
        items: input.items ?? [],
        botId: input.botId,
        dryRun: Boolean(input.dryRun),
        clientRequestId:
          input.clientRequestId ??
          (input.dryRun ? undefined : `lib-note-todos-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`),
      }),
    });
    return {
      mode: raw.mode,
      extractionSource: raw.extractionSource,
      created: (raw.created ?? []).map((item) => ({
        id: String(item.id ?? ""),
        title: String(item.title ?? ""),
        kind: String(item.kind ?? "todo"),
        status: String(item.status ?? "open"),
      })),
      drafts: raw.drafts ?? [],
      entry: normalizeServerLibraryEntryView(raw.entry),
    };
  }

  async searchLibraryOutcomes(query?: string, limit = 20): Promise<LibraryOutcomeSearchItem[]> {
    const sp = new URLSearchParams({ limit: String(limit) });
    if (query && query.trim()) sp.set("query", query.trim());
    const raw = await this.request<{
      items?: Array<{ id?: string; title?: string; kind?: string; status?: string }>;
    }>(`/api/v0/outcomes?${sp.toString()}`, { method: "GET" });
    return (raw.items ?? [])
      .filter((o) => Boolean(o.id))
      .map((o) => ({
        id: String(o.id),
        title: String(o.title ?? ""),
        kind: String(o.kind ?? "standard"),
        status: String(o.status ?? "active"),
      }));
  }

  async downloadLibraryOutputFile(outputFileUrl: string): Promise<Uint8Array> {
    const separator = outputFileUrl.includes("?") ? "&" : "?";
    const path = `${outputFileUrl}${separator}download=1`;
    const url = `${this.baseUrl}${path}`;
    const headers: Record<string, string> = {};
    const token = this.getToken();
    if (token) headers.Authorization = `Bearer ${token}`;
    const resp = await this.fetchImpl(url, { method: "GET", headers });
    if (!resp.ok) {
      throw new BotSeatApiError({
        code: "download_failed",
        message: `Download failed (${resp.status})`,
        status: resp.status,
      });
    }
    return new Uint8Array(await resp.arrayBuffer());
  }

  async updateLibraryItem(
    itemId: string,
    patch: { pinned?: boolean; trashed?: boolean },
  ): Promise<LibraryItem> {
    const encodedId = encodeURIComponent(itemId);
    let raw: ServerLibraryEntryRaw | null = null;
    if (patch.trashed === true) {
      raw = await this.request<ServerLibraryEntryRaw>(
        `/api/v0/library/entries/${encodedId}/trash`,
        { method: "POST", body: JSON.stringify({}) },
      );
    } else if (patch.trashed === false) {
      raw = await this.request<ServerLibraryEntryRaw>(
        `/api/v0/library/entries/${encodedId}/restore`,
        { method: "POST", body: JSON.stringify({}) },
      );
    }
    if (typeof patch.pinned === "boolean" && patch.trashed !== true) {
      raw = await this.request<ServerLibraryEntryRaw>(`/api/v0/library/entries/${encodedId}/pin`, {
        method: "POST",
        body: JSON.stringify({ pinned: patch.pinned }),
      });
    }
    if (!raw) {
      throw new BotSeatApiError({
        code: "invalid_request",
        message: "No library update field supplied",
        status: 400,
      });
    }
    return normalizeServerLibraryEntry(raw);
  }

  async forwardLibraryItem(
    itemId: string,
    targetBotId: string,
    note?: string,
  ): Promise<ForwardLibraryItemResult> {
    const raw = await this.request<{
      ok: boolean;
      channelId: string;
      messageId: string;
      targetBotId: string;
      entry: ServerLibraryEntryRaw;
    }>(`/api/v0/library/entries/${encodeURIComponent(itemId)}/forward`, {
      method: "POST",
      body: JSON.stringify({ targetBotId, note: note?.trim() || undefined }),
    });
    return {
      ok: Boolean(raw.ok),
      channelId: raw.channelId,
      messageId: raw.messageId,
      targetBotId: raw.targetBotId,
      entry: normalizeServerLibraryEntry(raw.entry),
      entryView: normalizeServerLibraryEntryView(raw.entry),
    };
  }

  async materializeLibraryItem(itemId: string): Promise<LibraryItem> {
    const raw = await this.request<ServerLibraryEntryRaw>(
      `/api/v0/library/entries/${encodeURIComponent(itemId)}/materialize`,
      { method: "POST" },
    );
    return normalizeServerLibraryEntry(raw);
  }

  async getPluginCenter(): Promise<PluginCenterSnapshot> {
    const raw = await this.request<Partial<PluginCenterSnapshot>>("/api/v0/plugins", {
      method: "GET",
    });
    return {
      plugins: Array.isArray(raw?.plugins) ? raw.plugins.map(normalizePluginItem) : [],
      lazyThreshold: typeof raw?.lazyThreshold === "number" ? raw.lazyThreshold : 20,
      tools: Array.isArray(raw?.tools) ? raw.tools : [],
      ...(typeof raw?.managed === "boolean" ? { managed: raw.managed } : {}),
      ...(raw?.policyStatus === "synced" || raw?.policyStatus === "unavailable"
        ? { policyStatus: raw.policyStatus }
        : {}),
      ...(typeof raw?.policyVersion === "number" ? { policyVersion: raw.policyVersion } : {}),
      ...(typeof raw?.allowCustomMcp === "boolean"
        ? { allowCustomMcp: raw.allowCustomMcp }
        : {}),
      ...(typeof raw?.allowCustomPluginSources === "boolean"
        ? { allowCustomPluginSources: raw.allowCustomPluginSources }
        : {}),
    };
  }

  async listPluginSkills(botId?: string): Promise<PluginSkillSummary[]> {
    const query = botId ? `?botId=${encodeURIComponent(botId)}` : "";
    const raw = await this.request<{ skills?: unknown[] }>(`/api/v0/plugin-skills${query}`, {
      method: "GET",
    });
    return Array.isArray(raw?.skills) ? raw.skills.map(normalizePluginSkill) : [];
  }

  async createPluginSkill(input: PluginSkillInput): Promise<PluginSkillSummary> {
    const raw = await this.request<{ skill?: unknown }>("/api/v0/plugin-skills", {
      method: "POST",
      body: JSON.stringify({
        botId: input.botId ?? null,
        slug: skillSlugFor(input.name),
        name: input.name,
        description: input.description ?? null,
        body: input.body,
      }),
    });
    return normalizePluginSkill(raw?.skill);
  }

  async updatePluginSkill(skillId: string, input: PluginSkillInput): Promise<PluginSkillSummary> {
    const raw = await this.request<{ skill?: unknown }>(
      `/api/v0/plugin-skills/${encodeURIComponent(skillId)}`,
      {
        method: "PUT",
        body: JSON.stringify({
          name: input.name,
          // `null` means "unchanged" server-side, so send "" to clear the description.
          description: input.description ?? "",
          body: input.body,
        }),
      },
    );
    return normalizePluginSkill(raw?.skill);
  }

  async deletePluginSkill(skillId: string): Promise<void> {
    await this.request<unknown>(`/api/v0/plugin-skills/${encodeURIComponent(skillId)}`, {
      method: "DELETE",
    });
  }

  async togglePluginInstall(pluginId: string, install: boolean): Promise<PluginCenterSnapshot> {
    if (install) {
      await this.request<unknown>("/api/v0/plugins/install", {
        method: "POST",
        body: JSON.stringify({ pluginKey: pluginId }),
      });
    } else {
      await this.request<unknown>(`/api/v0/plugins/${encodeURIComponent(pluginId)}`, {
        method: "DELETE",
      });
    }
    return this.getPluginCenter();
  }

  async importCustomConnector(
    kind: "mcp" | "openapi" | "url",
    name: string,
    spec: string,
    options?: OpenApiImportOptions,
  ): Promise<PluginCenterSnapshot> {
    if (kind === "mcp") {
      await this.request<unknown>("/api/v0/plugins/custom-mcp", {
        method: "POST",
        body: JSON.stringify({ rawJson: spec, confirmStdioExecution: true }),
      });
      return this.getPluginCenter();
    }
    if (kind === "openapi") {
      await this.request<unknown>("/api/v0/plugins/openapi/import", {
        method: "POST",
        body: JSON.stringify({
          name: name.trim() || "OpenAPI",
          specText: spec,
          baseUrlOverride: options?.baseUrlOverride?.trim() || undefined,
          auth: options?.auth,
          allowPrivateEndpoint: options?.allowPrivateEndpoint ?? false,
        }),
      });
      return this.getPluginCenter();
    }
    throw new Error(`Importing ${kind} connectors is not supported by this server yet`);
  }

  async getManagedCatalogConfig(): Promise<ManagedCatalogConfigView> {
    return this.request<ManagedCatalogConfigView>("/api/v0/plugins/managed-catalog/config", {
      method: "GET",
    });
  }

  async saveManagedCatalogConfig(
    patch: ManagedCatalogConfigUpdate,
  ): Promise<ManagedCatalogConfigView> {
    return this.request<ManagedCatalogConfigView>("/api/v0/plugins/managed-catalog/config", {
      method: "PUT",
      body: JSON.stringify(patch),
    });
  }

  async getOnlineDirectory(params?: {
    q?: string;
    cursor?: string;
    limit?: number;
    source?: string;
  }): Promise<OnlineDirectoryPage> {
    const qs = new URLSearchParams();
    if (params?.q?.trim()) qs.set("q", params.q.trim());
    if (params?.cursor?.trim()) qs.set("cursor", params.cursor.trim());
    if (params?.limit) qs.set("limit", String(params.limit));
    if (params?.source?.trim()) qs.set("source", params.source.trim());
    const suffix = qs.toString() ? `?${qs.toString()}` : "";
    const raw = await this.request<Partial<OnlineDirectoryPage>>(
      `/api/v0/plugins/online-directory${suffix}`,
      { method: "GET" },
    );
    return {
      items: Array.isArray(raw?.items) ? raw.items : [],
      nextCursor: typeof raw?.nextCursor === "string" ? raw.nextCursor : null,
      hasMore: Boolean(raw?.hasMore && raw?.nextCursor),
      sources: Array.isArray(raw?.sources) ? raw.sources : ["mcp_registry"],
      failedSources: Array.isArray(raw?.failedSources) ? raw.failedSources : [],
    };
  }

  async getOnlineDirectoryApp(id: string): Promise<OnlineDirectoryApp> {
    const raw = await this.request<{ app?: OnlineDirectoryApp }>(
      `/api/v0/plugins/online-directory/app?id=${encodeURIComponent(id)}`,
      { method: "GET" },
    );
    if (!raw?.app) throw new Error("Online app detail is unavailable");
    return raw.app;
  }

  async getOnlineDirectoryStats(): Promise<OnlineDirectoryStats> {
    const raw = await this.request<Partial<OnlineDirectoryStats>>(
      "/api/v0/plugins/online-directory/stats",
      { method: "GET" },
    );
    return {
      total: typeof raw?.total === "number" ? raw.total : 0,
      sources: Array.isArray(raw?.sources) ? raw.sources : [],
      updatedAt: typeof raw?.updatedAt === "string" ? raw.updatedAt : null,
      refreshing: Boolean(raw?.refreshing),
    };
  }

  async installOnlineApp(input: InstallOnlineAppInput): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/online-directory/install", {
      method: "POST",
      body: JSON.stringify({
        app: input.app,
        values: input.values ?? {},
        confirmLocalPackage: input.confirmLocalPackage ?? false,
      }),
    });
    return this.getPluginCenter();
  }

  async listPipedreamApps(query?: string): Promise<PipedreamAppSummary[]> {
    const qs = query?.trim() ? `?q=${encodeURIComponent(query.trim())}` : "";
    const raw = await this.request<{ apps?: PipedreamAppSummary[] }>(
      `/api/v0/plugins/managed-catalog/pipedream/apps${qs}`,
      { method: "GET" },
    );
    return Array.isArray(raw?.apps) ? raw.apps : [];
  }

  async createPipedreamConnectToken(appSlug?: string): Promise<PipedreamConnectTokenResult> {
    return this.request<PipedreamConnectTokenResult>(
      "/api/v0/plugins/managed-catalog/pipedream/connect-token",
      {
        method: "POST",
        body: JSON.stringify({
          appSlug: appSlug?.trim() || undefined,
          allowedOrigins:
            typeof window !== "undefined" && window.location?.origin
              ? [window.location.origin]
              : [],
        }),
      },
    );
  }

  async listComposioApps(query?: string): Promise<ComposioAppSummary[]> {
    const qs = query?.trim() ? `?q=${encodeURIComponent(query.trim())}` : "";
    const raw = await this.request<{ apps?: ComposioAppSummary[] }>(
      `/api/v0/plugins/managed-catalog/composio/apps${qs}`,
      { method: "GET" },
    );
    return Array.isArray(raw?.apps) ? raw.apps : [];
  }

  async initiateComposioConnection(
    appKey: string,
    redirectUri?: string,
  ): Promise<ComposioInitiateResult> {
    return this.request<ComposioInitiateResult>(
      "/api/v0/plugins/managed-catalog/composio/initiate",
      {
        method: "POST",
        body: JSON.stringify({
          appKey: appKey.trim(),
          redirectUri: redirectUri?.trim() || undefined,
        }),
      },
    );
  }

  async connectPipedream(input: ConnectPipedreamInput): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/managed-catalog/pipedream/connect", {
      method: "POST",
      body: JSON.stringify({
        appSlug: input.appSlug.trim(),
        clientId: input.clientId?.trim() || undefined,
        clientSecret: input.clientSecret || undefined,
        projectId: input.projectId?.trim() || undefined,
        environment: input.environment?.trim() || undefined,
        apiBaseUrl: input.apiBaseUrl?.trim() || undefined,
        remoteMcpUrl: input.remoteMcpUrl?.trim() || undefined,
      }),
    });
    return this.getPluginCenter();
  }

  async connectComposio(input: ConnectComposioInput): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/managed-catalog/composio/connect", {
      method: "POST",
      body: JSON.stringify({
        mode: input.mode || undefined,
        apiKey: input.apiKey || undefined,
        mcpUrl: input.mcpUrl?.trim() || undefined,
        apiBaseUrl: input.apiBaseUrl?.trim() || undefined,
      }),
    });
    return this.getPluginCenter();
  }

  async updateLazyToolPolicy(
    toolName: string,
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot> {
    if (patch.catalogMode) {
      await this.request<unknown>("/api/v0/plugins/tool-catalog/pin", {
        method: "PUT",
        body: JSON.stringify({ toolId: toolName, mode: patch.catalogMode }),
      });
    }
    if (patch.approval) {
      await this.request<unknown>("/api/v0/plugins/tool-catalog/permission", {
        method: "PUT",
        body: JSON.stringify({ toolId: toolName, mode: patch.approval }),
      });
    }
    return this.getPluginCenter();
  }

  async updateLazyToolPoliciesBatch(
    toolNames: string[],
    patch: { catalogMode?: ToolCatalogMode; approval?: ToolApprovalPolicy },
  ): Promise<PluginCenterSnapshot> {
    const unique = [...new Set(toolNames.map((n) => n.trim()).filter(Boolean))];
    if (unique.length === 0) return this.getPluginCenter();
    if (patch.catalogMode) {
      try {
        await this.request<unknown>("/api/v0/plugins/tool-catalog/pins", {
          method: "PUT",
          body: JSON.stringify({ toolIds: unique, mode: patch.catalogMode }),
        });
      } catch (err) {
        if (err instanceof BotSeatApiError && (err.status === 404 || err.status === 405)) {
          for (const toolId of unique) {
            await this.request<unknown>("/api/v0/plugins/tool-catalog/pin", {
              method: "PUT",
              body: JSON.stringify({ toolId, mode: patch.catalogMode }),
            });
          }
        } else {
          throw err;
        }
      }
    }
    if (patch.approval) {
      try {
        await this.request<unknown>("/api/v0/plugins/tool-catalog/permissions", {
          method: "PUT",
          body: JSON.stringify({ toolIds: unique, mode: patch.approval }),
        });
      } catch (err) {
        if (err instanceof BotSeatApiError && (err.status === 404 || err.status === 405)) {
          for (const toolId of unique) {
            await this.request<unknown>("/api/v0/plugins/tool-catalog/permission", {
              method: "PUT",
              body: JSON.stringify({ toolId, mode: patch.approval }),
            });
          }
        } else {
          throw err;
        }
      }
    }
    return this.getPluginCenter();
  }

  async resetToolPolicies(): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/tool-catalog/reset", { method: "POST" });
    return this.getPluginCenter();
  }

  async updateLazyThreshold(threshold: number): Promise<PluginCenterSnapshot> {
    await this.request<unknown>("/api/v0/plugins/tool-catalog/threshold", {
      method: "PUT",
      body: JSON.stringify({ threshold }),
    });
    return this.getPluginCenter();
  }

  async importPluginArchive(bytes: Uint8Array): Promise<PluginDraftView> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/plugin-drafts/archive", {
      method: "POST",
      body: bytes as unknown as BodyInit,
      headers: { "Content-Type": "application/zip" },
    });
    return normalizePluginDraft(raw?.draft, raw);
  }

  async importPluginFiles(files: Record<string, string>): Promise<PluginDraftView> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/plugin-drafts/import", {
      method: "POST",
      body: JSON.stringify({ files }),
    });
    return normalizePluginDraft(raw?.draft, raw);
  }

  async importPluginUrl(url: string): Promise<PluginDraftView> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/plugin-drafts/url", {
      method: "POST",
      body: JSON.stringify({ url }),
    });
    return normalizePluginDraft(raw?.draft, raw);
  }

  async savePluginDraft(id: string, manifest: Record<string, unknown>): Promise<PluginDraftView> {
    const raw = await this.request<Record<string, unknown>>(
      `/api/v0/plugin-drafts/${encodeURIComponent(id)}`,
      { method: "PUT", body: JSON.stringify({ manifest }) },
    );
    return normalizePluginDraft(raw?.draft, raw);
  }

  async deletePluginDraft(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/plugin-drafts/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async installPluginDraft(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/plugin-drafts/${encodeURIComponent(id)}/install`, {
      method: "POST",
    });
  }

  async exportPluginPackage(id: string, draft: boolean): Promise<Blob> {
    const path = draft
      ? `/api/v0/plugin-drafts/${encodeURIComponent(id)}/export`
      : `/api/v0/plugins/${encodeURIComponent(id)}/export`;
    const response = await this.requestRaw(path, { method: "GET" });
    if (!response.ok) {
      const text = await response.text().catch(() => "");
      let message = text || `Export failed (${response.status})`;
      try {
        message = (JSON.parse(text) as { error?: { message?: string } }).error?.message ?? message;
      } catch {
        // Plain-text error body.
      }
      throw new BotSeatApiError({ code: `http_${response.status}`, message, status: response.status });
    }
    return response.blob();
  }

  async createPluginSource(input: { name: string; url: string }): Promise<PluginSourceView> {
    const raw = await this.request<{ source?: unknown }>("/api/v0/plugin-sources", {
      method: "POST",
      body: JSON.stringify({ name: input.name, url: input.url }),
    });
    return normalizePluginSource(raw?.source);
  }

  async updatePluginSource(
    id: string,
    input: { name: string; url: string; enabled?: boolean },
  ): Promise<PluginSourceView> {
    const raw = await this.request<{ source?: unknown }>(
      `/api/v0/plugin-sources/${encodeURIComponent(id)}`,
      { method: "PUT", body: JSON.stringify(input) },
    );
    return normalizePluginSource(raw?.source);
  }

  async deletePluginSource(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/plugin-sources/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async refreshPluginSource(id: string): Promise<PluginSourceView> {
    const raw = await this.request<{ source?: unknown }>(
      `/api/v0/plugin-sources/${encodeURIComponent(id)}/refresh`,
      { method: "POST" },
    );
    return normalizePluginSource(raw?.source);
  }

  async installPluginManifest(manifest: Record<string, unknown>, sourceId?: string): Promise<void> {
    await this.request<unknown>("/api/v0/plugins/install", {
      method: "POST",
      body: JSON.stringify({ manifest, ...(sourceId ? { sourceId } : {}) }),
    });
  }

  async listExternalCalendars(connectionId: string) {
    const raw = await this.request<{
      calendars?: ExternalCalendarSummary[];
      unavailable?: ExternalCalendarUnavailable;
    }>(
      `/api/v0/schedule/external/calendars?connectionId=${encodeURIComponent(connectionId)}`,
      { method: "GET" },
    );
    return {
      calendars: Array.isArray(raw?.calendars) ? raw.calendars : [],
      ...(raw?.unavailable ? { unavailable: raw.unavailable } : {}),
    };
  }

  async listExternalCalendarEvents(input: {
    connectionId: string;
    calendarId: string;
    from: string;
    to: string;
    busyOnly: boolean;
  }) {
    const q = new URLSearchParams({
      connectionId: input.connectionId,
      calendarId: input.calendarId,
      from: input.from,
      to: input.to,
      busyOnly: String(input.busyOnly),
    });
    const raw = await this.request<{
      items?: ExternalCalendarItem[];
      unavailable?: ExternalCalendarUnavailable;
    }>(`/api/v0/schedule/external?${q.toString()}`, { method: "GET" });
    return {
      items: Array.isArray(raw?.items) ? raw.items : [],
      ...(raw?.unavailable ? { unavailable: raw.unavailable } : {}),
    };
  }

  async getLocationState(): Promise<UserLocationStateView> {
    return this.request<UserLocationStateView>("/api/v0/location", {
      method: "GET",
    });
  }

  async updateLocationSharing(input: {
    enabled: boolean;
    expectedRevision: string;
  }): Promise<UserLocationStateView> {
    return this.request<UserLocationStateView>("/api/v0/location/sharing", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async putUserLocation(input: {
    fix: DeviceLocationFix;
    sharingRevision: string;
  }): Promise<UserLocationStateView> {
    return this.request<UserLocationStateView>("/api/v0/location", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async clearUserLocation(): Promise<UserLocationStateView> {
    return this.request<UserLocationStateView>("/api/v0/location", {
      method: "DELETE",
    });
  }

  async getPluginManagement(): Promise<PluginManagementSnapshot> {
    const raw = await this.request<unknown>("/api/v0/plugin-management", {
      method: "GET",
    });
    return normalizePluginManagement(raw);
  }

  async getPluginConnectionConfiguration(
    connectionId: string,
  ): Promise<PluginConnectionConfiguration> {
    const raw = await this.request<unknown>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/configuration`,
      { method: "GET" },
    );
    return normalizePluginConnectionConfiguration(raw, connectionId);
  }

  async savePluginConnectionConfiguration(
    connectionId: string,
    req: ConfigureConnectionRequest,
  ): Promise<PluginConnectionConfiguration> {
    const raw = await this.request<unknown>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/configuration`,
      {
        method: "PUT",
        body: JSON.stringify(req),
      },
    );
    return normalizePluginConnectionConfiguration(raw, connectionId);
  }

  async connectPluginConnection(connectionId: string): Promise<PluginConnection> {
    const raw = await this.request<{ connection?: unknown }>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/connect`,
      { method: "POST" },
    );
    return normalizePluginConnection(raw?.connection ?? raw, connectionId);
  }

  async disconnectPluginConnection(connectionId: string): Promise<PluginConnection> {
    const raw = await this.request<{ connection?: unknown }>(
      this.pluginConnEndpoint(connectionId, "disconnect"),
      { method: "POST" },
    );
    return normalizePluginConnection(raw?.connection ?? raw, connectionId);
  }

  async restartPluginConnection(connectionId: string): Promise<PluginConnection> {
    const raw = await this.request<{ connection?: unknown }>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/restart`,
      { method: "POST" },
    );
    return normalizePluginConnection(raw?.connection ?? raw, connectionId);
  }

  async testPluginConnection(connectionId: string): Promise<PluginTestResult> {
    const raw = await this.request<{
      ok?: unknown;
      message?: unknown;
      connection?: unknown;
    }>(`/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/test`, {
      method: "POST",
    });
    return {
      ok: raw?.ok !== false,
      message: typeof raw?.message === "string" ? raw.message : null,
      connection: raw?.connection
        ? normalizePluginConnection(raw.connection, connectionId)
        : undefined,
    };
  }

  async getPluginConnectionStatuses(
    connectionIds: string[],
  ): Promise<PluginConnectionStatusItem[]> {
    const unique = Array.from(new Set(connectionIds.map((id) => id.trim()).filter(Boolean)));
    if (unique.length === 0) return [];
    const results: PluginConnectionStatusItem[] = [];
    for (let i = 0; i < unique.length; i += 50) {
      const batch = unique.slice(i, i + 50);
      const raw = await this.request<{ connections?: unknown[] }>(
        `/api/v0/plugin-connections/status?id=${encodeURIComponent(batch.join(","))}`,
        { method: "GET" },
      );
      if (Array.isArray(raw?.connections)) {
        for (const item of raw.connections) {
          results.push(normalizePluginConnectionStatus(item));
        }
      }
    }
    return results;
  }

  async createPluginConnectionAccount(
    connectionId: string,
    accountLabel: string,
  ): Promise<PluginConnection> {
    const raw = await this.request<{ connection?: unknown }>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/accounts`,
      {
        method: "POST",
        body: JSON.stringify({ accountLabel }),
      },
    );
    return normalizePluginConnection(raw?.connection ?? raw);
  }

  async renamePluginConnectionAccount(
    connectionId: string,
    accountLabel: string,
  ): Promise<PluginConnection> {
    const raw = await this.request<{ connection?: unknown }>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/account`,
      {
        method: "PATCH",
        body: JSON.stringify({ accountLabel }),
      },
    );
    return normalizePluginConnection(raw?.connection ?? raw, connectionId);
  }

  async deletePluginConnectionAccount(connectionId: string): Promise<void> {
    await this.request<unknown>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/account`,
      { method: "DELETE" },
    );
  }

  async pollPluginDeviceLink(
    connectionId: string,
    req: PluginDeviceLinkPollRequest,
  ): Promise<PluginDeviceLinkPollResult> {
    const raw = await this.request<Record<string, unknown>>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/device-link/poll`,
      {
        method: "POST",
        body: JSON.stringify(req),
      },
    );
    return normalizePluginDeviceLinkPollResult(raw);
  }

  async cancelPluginDeviceLink(connectionId: string): Promise<void> {
    await this.request<unknown>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/device-link/cancel`,
      { method: "POST" },
    );
  }

  async discoverSlackChrome(
    connectionId: string,
    machineId?: string,
  ): Promise<SlackChromeDiscoverResult> {
    const qs = machineId ? `?machineId=${encodeURIComponent(machineId)}` : "";
    return this.request<SlackChromeDiscoverResult>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/slack-chrome/discover${qs}`,
    );
  }

  async connectSlackChrome(
    connectionId: string,
    req: SlackChromeConnectRequest,
  ): Promise<SlackChromeConnectResult> {
    const raw = await this.request<Record<string, unknown>>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/slack-chrome/connect`,
      {
        method: "POST",
        body: JSON.stringify(req),
      },
    );
    const connRaw = raw.connection as Record<string, unknown> | undefined;
    return {
      ...(raw as unknown as SlackChromeConnectResult),
      connection: connRaw ? normalizePluginConnection(connRaw, connectionId) : undefined,
    };
  }

  async decideHostActionApproval(
    approvalId: string,
    decision: "approve" | "deny",
  ): Promise<void> {
    await this.request<unknown>(
      `/api/v0/host-action-approvals/${encodeURIComponent(approvalId)}/decide`,
      {
        method: "POST",
        body: JSON.stringify({ decision }),
      },
    );
  }

  async dshPairPluginConnection(connectionId: string, req: DshPairRequest): Promise<DshPairResult> {
    const raw = await this.request<{
      ok?: unknown;
      paired?: unknown;
      connection?: unknown;
      webhookUrl?: unknown;
    }>(
      `/api/v0/plugin-connections/${encodeURIComponent(connectionId)}/dsh-pair`,
      {
        method: "POST",
        body: JSON.stringify(req),
      },
    );
    return {
      ok: raw?.ok !== false,
      paired: raw?.paired !== false,
      connection: raw?.connection
        ? normalizePluginConnection(raw.connection, connectionId)
        : undefined,
      webhookUrl: typeof raw?.webhookUrl === "string" ? raw.webhookUrl : null,
    };
  }

  async startPluginOAuth(
    connectionId: string,
    req: StartPluginOAuthRequest,
  ): Promise<StartPluginOAuthResult> {
    const raw = await this.request<Record<string, unknown>>(
      this.pluginConnEndpoint(connectionId, "authenticate"),
      {
        method: "POST",
        body: JSON.stringify(req),
      },
    );
    const cbMode = raw?.oauthCallbackMode;
    return {
      authorizationUrl: typeof raw?.authorizationUrl === "string" ? raw.authorizationUrl : "",
      state: typeof raw?.state === "string" ? raw.state : "",
      codeChallengeMethod:
        typeof raw?.codeChallengeMethod === "string" ? raw.codeChallengeMethod : undefined,
      oauthCallbackMode:
        cbMode === "desktop" || cbMode === "server" || cbMode === "manual" ? cbMode : undefined,
      redirectUri: typeof raw?.redirectUri === "string" ? raw.redirectUri : undefined,
    };
  }

  async completePluginOAuthCallback(
    connectionId: string,
    req: PluginOAuthCallbackRequest,
  ): Promise<PluginOAuthExchangeResult> {
    const raw = await this.request<{
      authenticated?: unknown;
      cancelled?: unknown;
      error?: unknown;
      errorDescription?: unknown;
      connection?: unknown;
    }>(this.pluginConnEndpoint(connectionId, "authenticate/callback"), {
      method: "POST",
      body: JSON.stringify(req),
    });
    return {
      authenticated: raw?.authenticated === true,
      cancelled: typeof raw?.cancelled === "boolean" ? raw.cancelled : undefined,
      error: typeof raw?.error === "string" ? raw.error : undefined,
      errorDescription:
        typeof raw?.errorDescription === "string" ? raw.errorDescription : undefined,
      connection: raw?.connection
        ? normalizePluginConnection(raw.connection, connectionId)
        : undefined,
    };
  }

  async submitPluginManualAuth(
    connectionId: string,
    req: ManualPluginAuthRequest,
  ): Promise<PluginOAuthExchangeResult> {
    const raw = await this.request<{ authenticated?: unknown; connection?: unknown }>(
      this.pluginConnEndpoint(connectionId, "authenticate/manual"),
      {
        method: "POST",
        body: JSON.stringify(req),
      },
    );
    return {
      authenticated: raw?.authenticated === true,
      connection: raw?.connection
        ? normalizePluginConnection(raw.connection, connectionId)
        : undefined,
    };
  }

  async cancelPluginOAuth(
    connectionId: string,
    req?: { state?: string; redirectUri?: string },
  ): Promise<void> {
    await this.request<unknown>(
      this.pluginConnEndpoint(connectionId, "authenticate/cancel"),
      req && (req.state || req.redirectUri)
        ? { method: "POST", body: JSON.stringify(req) }
        : { method: "POST" },
    );
  }

  async getPluginNotificationSubscription(
    connectionId: string,
  ): Promise<PluginNotificationSubscription> {
    const raw = await this.request<{ subscription?: unknown }>(
      this.pluginConnEndpoint(connectionId, "notifications"),
      { method: "GET" },
    );
    return normalizePluginNotificationSubscription(raw?.subscription ?? raw);
  }

  async updatePluginNotificationSubscription(
    connectionId: string,
    subscription: PluginNotificationSubscription,
  ): Promise<PluginNotificationSubscription> {
    const raw = await this.request<{ subscription?: unknown }>(
      this.pluginConnEndpoint(connectionId, "notifications"),
      {
        method: "PUT",
        body: JSON.stringify(subscription),
      },
    );
    return normalizePluginNotificationSubscription(raw?.subscription ?? raw);
  }

  async testPluginNotification(connectionId: string): Promise<PluginNotificationTestOutcome> {
    const raw = await this.request<{ outcome?: Record<string, unknown> }>(
      this.pluginConnEndpoint(connectionId, "notifications/test"),
      { method: "POST" },
    );
    const o = (raw?.outcome ?? raw ?? {}) as Record<string, unknown>;
    return {
      sent: o.sent === true,
      retryable: o.retryable === true,
      retryAfterSeconds:
        typeof o.retryAfterSeconds === "number"
          ? o.retryAfterSeconds
          : typeof o.retry_after_seconds === "number"
            ? o.retry_after_seconds
            : null,
      error: typeof o.error === "string" && o.error ? o.error : null,
    };
  }

  async getPluginMessagingBinding(connectionId: string): Promise<PluginMessagingBindingView> {
    const raw = await this.request<unknown>(
      this.pluginConnEndpoint(connectionId, "messaging"),
      { method: "GET" },
    );
    return normalizePluginMessagingBindingView(raw);
  }

  async savePluginMessagingBinding(
    connectionId: string,
    req: UpsertPluginMessagingBindingRequest,
  ): Promise<PluginMessagingBindingView> {
    const raw = await this.request<unknown>(
      this.pluginConnEndpoint(connectionId, "messaging"),
      {
        method: "PUT",
        body: JSON.stringify(req),
      },
    );
    return normalizePluginMessagingBindingView(raw);
  }

  async deletePluginMessagingBinding(connectionId: string): Promise<{ deleted: boolean }> {
    const raw = await this.request<{ deleted?: boolean }>(
      this.pluginConnEndpoint(connectionId, "messaging"),
      { method: "DELETE" },
    );
    return { deleted: Boolean(raw?.deleted) };
  }

  async getDingTalkWorkspaceRuntime(force = false): Promise<DingTalkStatus> {
    const suffix = force ? "?force=1" : "";
    return this.request<DingTalkStatus>(
      `/api/v0/plugins/dingtalk-workspace/runtime${suffix}`,
      { method: "GET" },
    );
  }

  async postDingTalkWorkspaceRuntime(input: DingTalkActionInput): Promise<DingTalkStatus> {
    return this.request<DingTalkStatus>("/api/v0/plugins/dingtalk-workspace/runtime", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async getSettingsWorkspace(): Promise<SettingsWorkspaceSnapshot> {
    const raw = await this.request<Partial<SettingsWorkspaceSnapshot>>("/api/v0/settings", {
      method: "GET",
    });
    return {
      modelProviders: Array.isArray(raw?.modelProviders) ? raw.modelProviders : [],
      tokenUsage: {
        status: raw?.tokenUsage?.status ?? "unavailable",
        periodLabel: raw?.tokenUsage?.periodLabel ?? "current_month",
        inputTokens: raw?.tokenUsage?.inputTokens ?? null,
        outputTokens: raw?.tokenUsage?.outputTokens ?? null,
        totalRequests: raw?.tokenUsage?.totalRequests ?? null,
        quotaLabel: raw?.tokenUsage?.quotaLabel ?? null,
      },
      voiceNotes: {
        enabled: Boolean(raw?.voiceNotes?.enabled),
        autoTranscribe: Boolean(raw?.voiceNotes?.autoTranscribe),
        language: raw?.voiceNotes?.language ?? "zh-CN",
        modelName: raw?.voiceNotes?.modelName ?? null,
      },
      serverRuntime: {
        sandboxMode: raw?.serverRuntime?.sandboxMode ?? "docker",
        cloudDesktopResolution: raw?.serverRuntime?.cloudDesktopResolution ?? "1280x800",
        remoteAccessMode: raw?.serverRuntime?.remoteAccessMode ?? "local",
        instanceVersion: raw?.serverRuntime?.instanceVersion ?? "v0.1.0-beta.2",
        desktopVersion: raw?.serverRuntime?.desktopVersion ?? "0.1.0-beta.2",
        updateTrack: raw?.serverRuntime?.updateTrack ?? "stable",
      },
      webProviders: Array.isArray(raw?.webProviders) ? raw.webProviders : [],
      notifications: {
        enabled: raw?.notifications?.enabled ?? true,
        throttleSeconds: raw?.notifications?.throttleSeconds ?? 5,
        soundEnabled: raw?.notifications?.soundEnabled ?? true,
        onlyWhenUnfocused: raw?.notifications?.onlyWhenUnfocused ?? true,
      },
      localComputer: {
        deviceName: raw?.localComputer?.deviceName ?? "Local Computer",
        screenControlAuthorized: Boolean(raw?.localComputer?.screenControlAuthorized),
      },
    };
  }

  async saveModelProvider(provider: ModelProviderItem): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>("/api/v0/settings/model-providers", {
      method: "POST",
      body: JSON.stringify(provider),
    });
  }

  async testModelProvider(providerId: string): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>(
      `/api/v0/settings/model-providers/${encodeURIComponent(providerId)}/test`,
      { method: "POST" },
    );
  }

  async updateServerRuntime(
    patch: Partial<ServerRuntimeConfig>,
  ): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>("/api/v0/settings/server-runtime", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async prepareOutcomeGoReplace(input: { copyWorkspace: boolean }): Promise<{ ticket: string }> {
    return this.request<{ ticket: string }>("/api/v0/system/outcomego-import/prepare", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async getStorageSummary(): Promise<import("./types").StorageSummaryView> {
    return this.request<import("./types").StorageSummaryView>("/api/v0/storage/summary");
  }

  async getStorageSettings(): Promise<import("./types").StoragePolicyResponse> {
    return this.request<import("./types").StoragePolicyResponse>("/api/v0/storage/settings");
  }

  async updateStorageSettings(
    input: import("./types").StoragePolicySettings,
  ): Promise<import("./types").StoragePolicyResponse> {
    return this.request<import("./types").StoragePolicyResponse>("/api/v0/storage/settings", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async cleanupStorageBots(
    input: import("./types").CleanupStorageBotsRequest,
  ): Promise<import("./types").CleanupStorageBotsResponse> {
    return this.request<import("./types").CleanupStorageBotsResponse>(
      "/api/v0/storage/cleanup/bots",
      {
        method: "POST",
        body: JSON.stringify(input),
      },
    );
  }

  async cleanupStorageAttachments(
    input: import("./types").CleanupStorageAttachmentsRequest,
  ): Promise<import("./types").CleanupStorageAttachmentsResponse> {
    return this.request<import("./types").CleanupStorageAttachmentsResponse>(
      "/api/v0/storage/cleanup/attachments",
      {
        method: "POST",
        body: JSON.stringify(input),
      },
    );
  }

  async cleanupStorageLogs(
    input: import("./types").CleanupStorageLogsRequest,
  ): Promise<import("./types").CleanupStorageLogsResponse> {
    return this.request<import("./types").CleanupStorageLogsResponse>(
      "/api/v0/storage/cleanup/logs",
      {
        method: "POST",
        body: JSON.stringify(input),
      },
    );
  }

  async cleanupStorageSandbox(
    input: import("./types").CleanupStorageSandboxRequest,
  ): Promise<import("./types").CleanupStorageSandboxResponse> {
    return this.request<import("./types").CleanupStorageSandboxResponse>(
      "/api/v0/storage/cleanup/sandbox",
      {
        method: "POST",
        body: JSON.stringify(input),
      },
    );
  }

  async updateWebProvider(
    providerId: string,
    enabled: boolean,
  ): Promise<SettingsWorkspaceSnapshot> {
    return this.request<SettingsWorkspaceSnapshot>(
      `/api/v0/settings/web-providers/${encodeURIComponent(providerId)}`,
      { method: "PATCH", body: JSON.stringify({ enabled }) },
    );
  }

  async updateNotificationPrefs(
    patch: Partial<SettingsWorkspaceSnapshot["notifications"]>,
  ): Promise<SettingsWorkspaceSnapshot> {
    await this.patchNotificationPreferences({
      desktopEnabled: patch.enabled,
      onlyWhenUnfocused: patch.onlyWhenUnfocused,
    });
    return this.getSettingsWorkspace();
  }

  async issueVncTicket(
    botId: string,
    grant?: { controlId: string; generation: number },
  ): Promise<ScreenVncTicket> {
    return this.request<ScreenVncTicket>(
      `/api/v0/bots/${encodeURIComponent(botId)}/screen/vnc-ticket`,
      { method: "POST", body: JSON.stringify(grant ?? {}) },
    );
  }

  async setScreenTakeover(
    botId: string,
    input: ScreenTakeoverInput,
  ): Promise<ScreenTakeoverResult> {
    return this.request<ScreenTakeoverResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/screen/takeover`,
      { method: "POST", body: JSON.stringify(input) },
    );
  }

  async screenClipboard(
    botId: string,
    input: {
      operation: "copy" | "paste" | "cut";
      text?: string;
      controlId?: string;
      generation?: number;
    },
  ): Promise<{ operation: string; text: string; selectionOwnerAlive: boolean }> {
    return this.request<{ operation: string; text: string; selectionOwnerAlive: boolean }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/screen/clipboard`,
      { method: "POST", body: JSON.stringify(input) },
    );
  }

  async listInferencePresets(): Promise<InferenceProviderPreset[]> {
    return this.request<InferenceProviderPreset[]>("/api/v0/inference-provider-presets", {
      method: "GET",
    });
  }

  async detectLocalProviders(signal?: AbortSignal): Promise<LocalInferenceEndpoint[]> {
    return this.request<LocalInferenceEndpoint[]>("/api/v0/inference-provider-presets/local", {
      method: "GET",
      signal,
    });
  }

  async getInferenceSettings(providerId?: string): Promise<InferenceSettingsView> {
    const query = providerId ? `?provider=${encodeURIComponent(providerId)}` : "";
    const raw = await this.request<Partial<InferenceSettingsView>>(
      `/api/v0/server-settings${query}`,
      { method: "GET" },
    );
    return {
      inference: raw.inference ?? null,
      providers: raw.providers ?? [],
      models: Array.isArray(raw.models) ? raw.models : [],
      modelProviderId: raw.modelProviderId ?? "",
    };
  }

  async connectInferenceProvider(
    input: ConnectInferenceProviderInput,
  ): Promise<ConnectedInferenceProvider> {
    const raw = await this.request<{
      id: string;
      displayName: string;
      models?: InferenceModelOption[];
    }>("/api/v0/inference-providers", {
      method: "POST",
      body: JSON.stringify(input),
    });
    return {
      id: raw.id,
      displayName: raw.displayName,
      models: Array.isArray(raw.models) ? raw.models : [],
    };
  }

  async startProviderAuth(providerId: string, method: ProviderAuthSession["method"], createProfile?: boolean) {
    return this.request<ProviderAuthSession>(
      this.inferenceProviderEndpoint(providerId, "auth-sessions"),
      { method: "POST", body: JSON.stringify({ method, createProfile }) },
    );
  }

  private authSessionPath(sessionId: string) {
    return `/api/v0/inference-provider-auth-sessions/${encodeURIComponent(sessionId)}`;
  }

  async getProviderAuth(sessionId: string) {
    return this.request<ProviderAuthSession>(this.authSessionPath(sessionId), { method: "GET" });
  }

  async respondProviderAuth(sessionId: string, value: string, profileName?: string) {
    return this.request<ProviderAuthSession>(`${this.authSessionPath(sessionId)}/respond`, {
      method: "POST",
      body: JSON.stringify({ value, discoverModels: true, profileName }),
    });
  }

  async cancelProviderAuth(sessionId: string) {
    await this.request(this.authSessionPath(sessionId), { method: "DELETE" });
  }

  async selectInferenceModel(
    selection: InferenceSelection,
    signal?: AbortSignal,
  ): Promise<InferenceSelection> {
    return this.request<InferenceSelection>("/api/v0/server-settings/inference", {
      signal,
      method: "PATCH",
      body: JSON.stringify(selection),
    });
  }

  async testInference(
    selection: {
      providerId: string;
      modelId: string;
    },
    signal?: AbortSignal,
  ): Promise<InferenceTestResult> {
    return this.request<InferenceTestResult>("/api/v0/server-settings/inference/test", {
      signal,
      method: "POST",
      body: JSON.stringify(selection),
    });
  }

  async createBot(input: CreateBotInput): Promise<CreateBotResult> {
    return this.request<CreateBotResult>("/api/v0/bots", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async clearBotHistory(botId: string): Promise<ClearBotHistoryResult> {
    return this.request<ClearBotHistoryResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/clear-history`,
      {
        method: "POST",
      },
    );
  }

  async deleteBot(botId: string, options?: { confirm?: boolean }): Promise<DeleteBotResult> {
    const confirmed = options?.confirm === true;
    const query = confirmed ? "?confirm=true" : "";
    return this.request<DeleteBotResult>(`/api/v0/bots/${encodeURIComponent(botId)}${query}`, {
      method: "DELETE",
      body: JSON.stringify({ confirm: confirmed }),
    });
  }

  // ---- Complete Settings Modal APIs ----

  async getTimeZone(): Promise<UserTimeZoneView> {
    return this.request<UserTimeZoneView>("/api/v0/time-zone", { method: "GET" });
  }

  async patchTimeZone(patch: {
    detectedTimeZone?: string;
    overrideTimeZone?: string | null;
  }): Promise<UserTimeZoneView> {
    return this.request<UserTimeZoneView>("/api/v0/time-zone", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getNotificationPreferences(): Promise<NotificationPreferencesView> {
    return this.request<NotificationPreferencesView>("/api/v0/notification-preferences", {
      method: "GET",
    });
  }

  async patchNotificationPreferences(patch: {
    desktopEnabled?: boolean;
    onlyWhenUnfocused?: boolean;
    smartEnabled?: boolean;
    botMessageLevel?: "every_message" | "final_only";
  }): Promise<NotificationPreferencesView> {
    return this.request<NotificationPreferencesView>("/api/v0/notification-preferences", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getAccountPreferences(): Promise<AccountPreferences> {
    return this.request<AccountPreferences>("/api/v0/user-preferences", { method: "GET" });
  }

  async patchAccountPreferences(patch: Partial<AccountPreferences>): Promise<AccountPreferences> {
    return this.request<AccountPreferences>("/api/v0/user-preferences", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getFeatureSettings(): Promise<FeatureSettingsView> {
    return this.request<FeatureSettingsView>("/api/v0/feature-settings", { method: "GET" });
  }

  async patchFeatureSettings(patch: Record<string, unknown>): Promise<FeatureSettingsView> {
    return this.request<FeatureSettingsView>("/api/v0/feature-settings", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async getWorkspaceTokenUsage(window?: string): Promise<WorkspaceTokenUsageView> {
    const query = window ? `?window=${encodeURIComponent(window)}` : "";
    return this.request<WorkspaceTokenUsageView>(`/api/v0/workspace/token-usage${query}`, {
      method: "GET",
    });
  }

  async getWorkspaceProjectTokenUsage(
    window = "current_month",
  ): Promise<WorkspaceProjectTokenUsageView> {
    const query = window ? `?window=${encodeURIComponent(window)}` : "";
    return this.request<WorkspaceProjectTokenUsageView>(
      `/api/v0/workspace/token-usage/projects${query}`,
      {
        method: "GET",
      },
    );
  }

  async getPersonalTokenUsageDetails(
    period: PersonalUsagePeriod,
    tzOffsetMinutes: number,
  ): Promise<PersonalTokenUsageDetailsView> {
    const params = new URLSearchParams({
      period,
      tzOffsetMinutes: String(tzOffsetMinutes),
    });
    return this.request<PersonalTokenUsageDetailsView>(
      `/api/v0/workspace/token-usage/details?${params.toString()}`,
      { method: "GET" },
    );
  }

  async disconnectInferenceProvider(id: string): Promise<void> {
    await this.request<unknown>(this.inferenceProviderEndpoint(id), {
      method: "DELETE",
    });
  }

  async removeCustomInferenceProvider(id: string): Promise<void> {
    const endpoint = `/api/v0/inference-custom-providers/${encodeURIComponent(id)}`;
    await this.request<unknown>(endpoint, { method: "DELETE" });
  }

  async getImageGenerationSettings(): Promise<ImageGenerationSettingsView> {
    return this.request<ImageGenerationSettingsView>("/api/v0/server-settings/image-generation", {
      method: "GET",
    });
  }

  async putImageGenerationSettings(input: {
    enabled?: boolean;
    model: ImageModelRef | null;
    editModel: ImageModelRef | null;
    maxCallsPerTurn: number | null;
  }): Promise<ImageGenerationSettingsView> {
    return this.request<ImageGenerationSettingsView>("/api/v0/server-settings/image-generation", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async listImageGenerationModels(providerId: string): Promise<ImageCandidateModelView[]> {
    const res = await this.request<{ models?: ImageCandidateModelView[] }>(
      `/api/v0/server-settings/image-generation/models?providerId=${encodeURIComponent(providerId)}`,
      { method: "GET" },
    );
    return Array.isArray(res?.models) ? res.models : [];
  }

  async testImageGeneration(input: {
    providerId: string;
    modelId: string;
    mode: "generate" | "edit";
  }): Promise<ImageGenerationTestResult> {
    return this.request<ImageGenerationTestResult>(
      "/api/v0/server-settings/image-generation/test",
      {
        method: "POST",
        body: JSON.stringify({
          mode: input.mode,
          model: { providerId: input.providerId, modelId: input.modelId },
        }),
      },
    );
  }

  async getTranscriptionSettings(): Promise<TranscriptionSettingsView> {
    return this.request<TranscriptionSettingsView>("/api/v0/server-settings/transcription", {
      method: "GET",
    });
  }

  async putTranscriptionSettings(input: {
    enabled: boolean;
    provider: string;
    baseUrl?: string | null;
    model: string;
    language: string;
    apiKey?: string | null;
    clearApiKey?: boolean;
  }): Promise<TranscriptionSettingsView> {
    return this.request<TranscriptionSettingsView>("/api/v0/server-settings/transcription", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async checkTranscription(): Promise<TranscriptionCheckResult> {
    return this.request<TranscriptionCheckResult>("/api/v0/server-settings/transcription/check", {
      method: "POST",
      body: JSON.stringify({}),
    });
  }

  async getVoiceSettings(): Promise<VoiceSettingsFullView> {
    return this.request<VoiceSettingsFullView>("/api/v0/server-settings/voice", { method: "GET" });
  }

  async putVoiceSettings(input: Record<string, unknown>): Promise<VoiceSettingsFullView> {
    return this.request<VoiceSettingsFullView>("/api/v0/server-settings/voice", {
      method: "PUT",
      body: JSON.stringify(input),
    });
  }

  async checkVoiceStage(stage: "stt" | "tts"): Promise<VoiceCheckResultView> {
    return this.request<VoiceCheckResultView>("/api/v0/server-settings/voice/check", {
      method: "POST",
      body: JSON.stringify({ stage }),
    });
  }

  async previewVoiceTts(): Promise<Blob> {
    const headers: Record<string, string> = {
      "Content-Type": "application/json",
    };
    const token = this.getToken();
    if (token) {
      headers.Authorization = `Bearer ${token}`;
    }
    const res = await this.fetchImpl(`${this.baseUrl}/api/v0/server-settings/voice/check`, {
      method: "POST",
      headers,
      body: JSON.stringify({ stage: "tts", preview: true }),
    });
    if (res.status === 401) {
      this.onUnauthorized?.();
      throw new BotSeatApiError({ status: 401, code: "unauthorized", message: "Session expired" });
    }
    const contentType = res.headers.get("content-type") ?? "";
    if (!res.ok || contentType.includes("application/json")) {
      let msg = `Voice preview failed (${res.status})`;
      try {
        const body = (await res.json()) as {
          message?: string;
          code?: string;
          error?: { message?: string };
        };
        msg = body?.error?.message ?? body?.message ?? body?.code ?? msg;
      } catch {
        // ignore non-JSON body
      }
      throw new BotSeatApiError({ status: res.status, code: "voice_preview_failed", message: msg });
    }
    return res.blob();
  }

  async listVoiceLocalModels(): Promise<VoiceLocalModelsView> {
    const raw = await this.request<Partial<VoiceLocalModelsView> & { models?: VoiceLocalModelItem[] }>(
      "/api/v0/server-settings/voice/models",
      { method: "GET" },
    );
    return {
      available: raw.available ?? true,
      health: raw.health ?? (raw.available === false ? "unavailable" : "ready"),
      catalogVersion: raw.catalogVersion,
      retention: raw.retention,
      error: raw.error ?? null,
      models: Array.isArray(raw.models) ? raw.models : [],
    };
  }

  async runVoiceLocalModelAction(input: {
    modelId: string;
    action: VoiceLocalModelAction;
  }): Promise<Record<string, unknown>> {
    return this.request<Record<string, unknown>>("/api/v0/server-settings/voice/models/actions", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async createVoiceSession(input: VoiceSessionCreateInput): Promise<VoiceSessionTicketView> {
    return this.request<VoiceSessionTicketView>("/api/v0/voice/sessions", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async endVoiceSession(sessionId: string): Promise<{ ok: boolean }> {
    return this.request<{ ok: boolean }>(`/api/v0/voice/sessions/${encodeURIComponent(sessionId)}`, {
      method: "DELETE",
    });
  }

  async issueVoiceReconnectTicket(sessionId: string): Promise<VoiceSessionTicketView> {
    return this.request<VoiceSessionTicketView>(
      `/api/v0/voice/sessions/${encodeURIComponent(sessionId)}/tickets`,
      { method: "POST", body: JSON.stringify({}) },
    );
  }

  resolveVoiceWebSocketUrl(path: string): string {
    const normalizedPath = path.startsWith("/") ? path : `/${path}`;
    const trimmedBase = this.baseUrl.replace(/\/+$/, "");
    if (/^https?:\/\//i.test(trimmedBase)) {
      const wsBase = trimmedBase.replace(/^http/i, "ws");
      return `${wsBase}${normalizedPath}`;
    }
    if (typeof window !== "undefined" && window.location?.origin) {
      const wsOrigin = window.location.origin.replace(/^http/i, "ws");
      return `${wsOrigin}${trimmedBase}${normalizedPath}`;
    }
    return `ws://127.0.0.1:8787${normalizedPath}`;
  }

  async listExecutionEnvironments(): Promise<{ computers: ExecutionEnvironmentView[] }> {
    const raw = await this.request<{
      computers?: Array<ExecutionEnvironmentView & { baseUrl?: string; role?: string }>;
      environments?: Array<ExecutionEnvironmentView & { baseUrl?: string; role?: string }>;
      items?: Array<ExecutionEnvironmentView & { baseUrl?: string; role?: string }>;
    }>("/api/v0/execution-environments", { method: "GET" });
    const list = raw.computers ?? raw.environments ?? raw.items ?? [];
    return {
      computers: list.map((item) => ({
        ...item,
        status: item.status ?? item.lifecycleState,
        endpointUrl: item.endpointUrl ?? item.baseUrl ?? null,
        isDefault: item.isDefault ?? item.role === "default",
        boundBotCount: item.boundBotCount ?? 0,
      })),
    };
  }

  async createExecutionEnvironment(input: {
    name: string;
    endpointUrl: string;
    controlToken?: string;
    browserProfileMode: "shared" | "isolated";
    isDefault?: boolean;
    notes?: string;
    viewerPortBase?: number | null;
  }): Promise<ExecutionEnvironmentView> {
    return this.request<ExecutionEnvironmentView>("/api/v0/execution-environments", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async updateExecutionEnvironment(
    id: string,
    patch: {
      name?: string;
      endpointUrl?: string;
      controlToken?: string;
      browserProfileMode?: "shared" | "isolated";
      isDefault?: boolean;
      notes?: string | null;
      viewerPortBase?: number | null;
    },
  ): Promise<ExecutionEnvironmentView> {
    return this.request<ExecutionEnvironmentView>(
      `/api/v0/execution-environments/${encodeURIComponent(id)}`,
      { method: "PATCH", body: JSON.stringify(patch) },
    );
  }

  async deleteExecutionEnvironment(
    id: string,
    opts?: { reassignToDefault?: boolean },
  ): Promise<void> {
    const query = opts?.reassignToDefault ? "?reassignToDefault=true" : "";
    await this.request<unknown>(
      `/api/v0/execution-environments/${encodeURIComponent(id)}${query}`,
      {
        method: "DELETE",
      },
    );
  }

  async testExecutionEnvironment(id: string): Promise<ExecutionEnvironmentTestResult> {
    return this.request<ExecutionEnvironmentTestResult>(
      `/api/v0/execution-environments/${encodeURIComponent(id)}/test`,
      { method: "POST" },
    );
  }

  async getExecutionEnvironmentsTelemetry(): Promise<{ items: CloudComputerTelemetryItem[] }> {
    const raw = await this.request<{ items?: CloudComputerTelemetryItem[] }>(
      "/api/v0/execution-environments/telemetry",
      { method: "GET" },
    );
    return { items: raw.items ?? [] };
  }

  async getSidebarLayout(): Promise<SidebarLayoutSaved> {
    return this.request<SidebarLayoutSaved>("/api/v0/settings/sidebar", { method: "GET" });
  }

  async saveSidebarLayout(write: SidebarLayoutWrite): Promise<SidebarLayoutSaved> {
    return this.request<SidebarLayoutSaved>("/api/v0/settings/sidebar", {
      method: "PATCH",
      body: JSON.stringify(write),
    });
  }

  async getBrowserNetworkSettings(computerId?: string): Promise<BrowserNetworkConfigView> {
    const query = computerId ? `?computerId=${encodeURIComponent(computerId)}` : "";
    return this.request<BrowserNetworkConfigView>(
      `/api/v0/server-settings/browser-network${query}`,
      {
        method: "GET",
      },
    );
  }

  async patchBrowserNetworkSettings(patch: {
    mode?: string;
    machineId?: string | null;
    sourceOrder?: string[];
    expectedRevision?: number;
    computerId?: string;
  }): Promise<BrowserNetworkConfigView> {
    return this.request<BrowserNetworkConfigView>("/api/v0/server-settings/browser-network", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async retryBrowserNetwork(): Promise<BrowserNetworkConfigView> {
    return this.request<BrowserNetworkConfigView>("/api/v0/server-settings/browser-network/retry", {
      method: "POST",
    });
  }

  async probeBrowserNetworkEgress(computerId?: string): Promise<BrowserNetworkEgressView> {
    const query = computerId ? `?computerId=${encodeURIComponent(computerId)}` : "";
    return this.request<BrowserNetworkEgressView>(
      `/api/v0/server-settings/browser-network/egress${query}`,
      { method: "POST" },
    );
  }

  async probeBrowserNetworkQuality(computerId?: string): Promise<BrowserNetworkQualityView> {
    const query = computerId ? `?computerId=${encodeURIComponent(computerId)}` : "";
    return this.request<BrowserNetworkQualityView>(
      `/api/v0/server-settings/browser-network/quality${query}`,
      { method: "POST" },
    );
  }

  async getComputerNetworkPolicy(computerId?: string): Promise<ComputerNetworkPolicyView> {
    const query = computerId ? `?computerId=${encodeURIComponent(computerId)}` : "";
    return this.request<ComputerNetworkPolicyView>(
      `/api/v0/server-settings/computer-network-policy${query}`,
      { method: "GET" },
    );
  }

  async patchComputerNetworkPolicy(patch: {
    computerId?: string;
    mode: ComputerNetworkPolicyMode;
    rules: ComputerNetworkPolicyRule[];
    expectedRevision: number;
  }): Promise<ComputerNetworkPolicyView> {
    return this.request<ComputerNetworkPolicyView>(
      "/api/v0/server-settings/computer-network-policy",
      { method: "PATCH", body: JSON.stringify(patch) },
    );
  }

  async getComputerDisplay(computerId?: string): Promise<ComputerDisplayConfigView> {
    const query = computerId ? `?computerId=${encodeURIComponent(computerId)}` : "";
    return this.request<ComputerDisplayConfigView>(
      `/api/v0/server-settings/computer-display${query}`,
      { method: "GET" },
    );
  }

  async saveComputerDisplay(input: {
    width: number;
    height: number;
    computerId?: string;
  }): Promise<ComputerDisplayConfigView> {
    const query = input.computerId ? `?computerId=${encodeURIComponent(input.computerId)}` : "";
    return this.request<ComputerDisplayConfigView>(
      `/api/v0/server-settings/computer-display${query}`,
      { method: "PUT", body: JSON.stringify(input) },
    );
  }

  async getExecutionEnvironmentResources(computerId: string): Promise<ComputerResourceLimitsView> {
    return this.request<ComputerResourceLimitsView>(
      `/api/v0/execution-environments/${encodeURIComponent(computerId)}/resources`,
      { method: "GET" },
    );
  }

  async saveExecutionEnvironmentResources(
    computerId: string,
    input: {
      cpuLimitCores: number | null;
      memoryLimitBytes: number | null;
      dockerConfig?: ComputerDockerConfig;
    },
  ): Promise<ComputerResourceLimitsView> {
    return this.request<ComputerResourceLimitsView>(
      `/api/v0/execution-environments/${encodeURIComponent(computerId)}/resources`,
      { method: "PUT", body: JSON.stringify(input) },
    );
  }

  async listOutcomeAutoAcceptRules(): Promise<OutcomeAutoAcceptRuleView[]> {
    const raw = await this.request<{ rules?: OutcomeAutoAcceptRuleView[] }>(
      "/api/v0/outcomes/auto-accept-rules",
      { method: "GET" },
    );
    return raw.rules ?? [];
  }

  async createOutcomeAutoAcceptRule(input: {
    name: string;
    routineId?: string | null;
    botId?: string | null;
    sourceKind?: string | null;
  }): Promise<OutcomeAutoAcceptRuleView> {
    return this.request<OutcomeAutoAcceptRuleView>("/api/v0/outcomes/auto-accept-rules", {
      method: "POST",
      body: JSON.stringify(input),
    });
  }

  async updateOutcomeAutoAcceptRule(
    id: string,
    patch: {
      name?: string;
      routineId?: string | null;
      botId?: string | null;
      sourceKind?: string | null;
      enabled?: boolean;
    },
  ): Promise<OutcomeAutoAcceptRuleView> {
    return this.request<OutcomeAutoAcceptRuleView>(
      `/api/v0/outcomes/auto-accept-rules/${encodeURIComponent(id)}`,
      { method: "PATCH", body: JSON.stringify(patch) },
    );
  }

  async deleteOutcomeAutoAcceptRule(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/outcomes/auto-accept-rules/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async listPluginWork(): Promise<PluginWorkRecord[]> {
    try {
      const result = await this.request<{ items: PluginWorkRecord[] }>(
        "/api/v0/plugin-work?includeAll=true",
      );
      return result.items.filter((item) => item.plugin && item.summary);
    } catch (error) {
      // Older servers only accept a single bot, run or outcome filter.
      if (
        error instanceof BotSeatApiError &&
        error.status === 400 &&
        error.code === "invalid_query_parameter"
      )
        return [];
      throw error;
    }
  }

  async acknowledgePluginWork(id: string, revision: number) {
    await this.request(`/api/v0/plugin-work/${encodeURIComponent(id)}/acknowledge`, {
      method: "POST",
      body: JSON.stringify({ revision }),
    });
  }

  private calendarUrl(path: string) {
    return new URL(path, this.baseUrl || globalThis.location.href).href;
  }

  async listCalendarFeeds(): Promise<CalendarFeedRecord[]> {
    const { feeds } = await this.request<{
      feeds: Array<CalendarFeedRecord & { created_at?: string }>;
    }>("/api/v0/calendar/feeds");
    return feeds.map((f) => ({
      id: f.id,
      name: f.name,
      createdAt: f.createdAt ?? f.created_at ?? "",
      url: "",
    }));
  }

  private async issueFeed(path: string, name?: string): Promise<CalendarFeedRecord> {
    const { feed, feedPath } = await this.request<{
      feed: CalendarFeedRecord & { created_at?: string };
      feedPath: string;
    }>(path, {
      method: "POST",
      body: name ? JSON.stringify({ name }) : undefined,
    });
    return {
      id: feed.id,
      name: feed.name,
      createdAt: feed.createdAt ?? feed.created_at ?? "",
      url: this.calendarUrl(feedPath),
    };
  }

  createCalendarFeed(name: string) {
    return this.issueFeed("/api/v0/calendar/feeds", name);
  }

  rotateCalendarFeed(id: string) {
    return this.issueFeed(`/api/v0/calendar/feeds/${encodeURIComponent(id)}/rotate`);
  }

  async deleteCalendarFeed(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/calendar/feeds/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async listCalendarSyncAccounts(): Promise<CalendarSyncAccountRecord[]> {
    const { accounts } = await this.request<{ accounts: CalendarSyncAccountRecord[] }>(
      "/api/v0/calendar/sync-accounts",
    );
    return accounts.map((a) => ({
      ...a,
      label: a.label || a.username,
      caldavUrl: this.calendarUrl("/caldav/"),
      passwordOnce: null,
    }));
  }

  private async issueCalendarAccount(path: string, label?: string, writable = false) {
    const { account, password, caldavUrl } = await this.request<{
      account: CalendarSyncAccountRecord;
      password: string;
      caldavUrl?: string;
    }>(path, { method: "POST", body: label ? JSON.stringify({ label, writable }) : undefined });
    return {
      ...account,
      label: account.label || account.username,
      caldavUrl: this.calendarUrl(caldavUrl || "/caldav/"),
      passwordOnce: password,
    };
  }

  createCalendarSyncAccount(label: string, writable = false) {
    return this.issueCalendarAccount("/api/v0/calendar/sync-accounts", label, writable);
  }

  rotateCalendarSyncAccount(id: string) {
    return this.issueCalendarAccount(
      `/api/v0/calendar/sync-accounts/${encodeURIComponent(id)}/rotate`,
    );
  }

  async deleteCalendarSyncAccount(id: string): Promise<void> {
    await this.request<unknown>(`/api/v0/calendar/sync-accounts/${encodeURIComponent(id)}`, {
      method: "DELETE",
    });
  }

  async getSystemVersion(): Promise<SystemVersionView> {
    return this.request<SystemVersionView>("/api/v0/system/version", { method: "GET" });
  }

  async getSystemUpdate(): Promise<ServerUpdateView> {
    return this.request<ServerUpdateView>("/api/v0/system/update", { method: "GET" });
  }

  async triggerSystemUpdate(targetVersion?: string): Promise<ServerUpdateView> {
    return this.request<ServerUpdateView>("/api/v0/system/update", {
      method: "POST",
      ...(targetVersion ? { body: JSON.stringify({ targetVersion }) } : {}),
    });
  }

  async getBusyBots(): Promise<BusyBotsView> {
    return this.request<BusyBotsView>("/api/v0/system/busy-bots", { method: "GET" });
  }

  async stopBot(botId: string): Promise<void> {
    await this.request(`/api/v0/bots/${encodeURIComponent(botId)}/stop`, { method: "POST" });
  }

  async getUpdateChannel(): Promise<{ channel: "stable" | "beta" }> {
    const raw = await this.request<{ channel?: string; updateChannel?: string }>(
      "/api/v0/system/update-channel",
      { method: "GET" },
    );
    return { channel: (raw.channel ?? raw.updateChannel) === "beta" ? "beta" : "stable" };
  }

  async putUpdateChannel(channel: "stable" | "beta"): Promise<{ channel: "stable" | "beta" }> {
    const raw = await this.request<{ channel?: string; updateChannel?: string }>(
      "/api/v0/system/update-channel",
      { method: "PUT", body: JSON.stringify({ channel }) },
    );
    return { channel: (raw.channel ?? raw.updateChannel) === "beta" ? "beta" : "stable" };
  }

  async getSystemActivity(): Promise<SystemActivityView> {
    return this.request<SystemActivityView>("/api/v0/system/activity", { method: "GET" });
  }

  async getAutomationWebhookPublicUrl(): Promise<AutomationWebhookPublicUrlView> {
    return this.request<AutomationWebhookPublicUrlView>(
      "/api/v0/server-settings/automation-webhook-public-url",
      { method: "GET" },
    );
  }

  async putAutomationWebhookPublicUrl(publicUrl: string): Promise<AutomationWebhookPublicUrlView> {
    return this.request<AutomationWebhookPublicUrlView>(
      "/api/v0/server-settings/automation-webhook-public-url",
      { method: "PUT", body: JSON.stringify({ publicUrl }) },
    );
  }

  async checkAutomationWebhookPublicUrl(
    publicUrl: string,
  ): Promise<AutomationWebhookPublicUrlCheck> {
    const result = await this.request<{ reachable?: boolean; ok?: boolean; message?: string }>(
      "/api/v0/server-settings/automation-webhook-public-url/check",
      { method: "POST", body: JSON.stringify({ publicUrl }) },
    );
    return { ok: result.reachable ?? result.ok ?? false, message: result.message };
  }

  async getPluginWebhookBaseUrl(): Promise<PluginWebhookBaseUrlView> {
    const raw = await this.request<{
      baseUrl?: string | null;
      pluginWebhookBaseUrl?: string | null;
      warning?: boolean;
    }>("/api/v0/server-settings/plugin-webhook-base-url", { method: "GET" });
    return {
      baseUrl: raw.baseUrl ?? raw.pluginWebhookBaseUrl ?? null,
      warning: raw.warning,
    };
  }

  async putPluginWebhookBaseUrl(baseUrl: string | null): Promise<PluginWebhookBaseUrlView> {
    const raw = await this.request<{
      baseUrl?: string | null;
      pluginWebhookBaseUrl?: string | null;
      warning?: boolean;
    }>("/api/v0/server-settings/plugin-webhook-base-url", {
      method: "PUT",
      body: JSON.stringify({ pluginWebhookBaseUrl: baseUrl }),
    });
    return {
      baseUrl: raw.baseUrl ?? raw.pluginWebhookBaseUrl ?? null,
      warning: raw.warning,
    };
  }

  async listMachines(): Promise<HostMachinePublicView[]> {
    const raw = await this.request<{ machines?: HostMachinePublicView[] }>("/api/v0/machines", {
      method: "GET",
    });
    return raw.machines ?? [];
  }

  async patchMachine(machineId: string, enabled: boolean): Promise<HostMachinePublicView> {
    return this.request<HostMachinePublicView>(
      `/api/v0/machines/${encodeURIComponent(machineId)}`,
      { method: "PATCH", body: JSON.stringify({ enabled }) },
    );
  }

  async deleteMachine(machineId: string): Promise<void> {
    await this.request<unknown>(`/api/v0/machines/${encodeURIComponent(machineId)}`, {
      method: "DELETE",
    });
  }

  async cleanupMachines(mode: "offline" | "duplicates"): Promise<void> {
    await this.request<unknown>("/api/v0/machines/cleanup", {
      method: "POST",
      body: JSON.stringify({ mode }),
    });
  }

  async getWebProvidersConfig(): Promise<WebProvidersFullView> {
    return this.request<WebProvidersFullView>("/api/v0/server-settings/web-providers", {
      method: "GET",
    });
  }

  async patchWebProvidersConfig(patch: {
    search?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    fetch?: { strategy: WebToolStrategy; providers: string[]; selected?: string | null };
    keys?: Array<{ tool: WebToolKind; provider: string; apiKey: string | null }>;
  }): Promise<WebProvidersFullView> {
    return this.request<WebProvidersFullView>("/api/v0/server-settings/web-providers", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
  }

  async checkWebProviderConfig(tool: WebToolKind, provider: string): Promise<WebProvidersFullView> {
    return this.request<WebProvidersFullView>("/api/v0/server-settings/web-providers/check", {
      method: "POST",
      body: JSON.stringify({ tool, provider }),
    });
  }

  // Spec 005.3 — Task Executor Profiles & Global Disabled Tools
  async getTaskSettings(): Promise<TaskConfiguration> {
    return this.request<TaskConfiguration>("/api/v0/server-settings/tasks", {
      method: "GET",
    });
  }

  async updateTaskSettings(config: TaskConfiguration): Promise<TaskConfiguration> {
    return this.request<TaskConfiguration>("/api/v0/server-settings/tasks", {
      method: "PATCH",
      body: JSON.stringify(config),
    });
  }

  // Spec 017 — Storage plugin browsing, import, per-bot access grants & approvals
  async getPluginsComposer(): Promise<{
    plugins: unknown[];
    storageConnections: ComposerStorageConnection[];
  }> {
    const raw = await this.request<{
      plugins?: unknown[];
      storageConnections?: unknown[];
    }>("/api/plugins/composer", { method: "GET" });
    return {
      plugins: Array.isArray(raw?.plugins) ? raw.plugins : [],
      storageConnections: Array.isArray(raw?.storageConnections)
        ? raw.storageConnections.map(normalizeComposerStorageConnection)
        : [],
    };
  }

  async listStorageRoots(connectionId: string): Promise<StorageRoot[]> {
    const raw = await this.request<{ roots?: StorageRoot[] }>(
      `/api/plugin-connections/${encodeURIComponent(connectionId)}/storage/roots`,
      { method: "GET" },
    );
    return Array.isArray(raw?.roots) ? raw.roots : [];
  }

  async listStorageEntries(
    connectionId: string,
    params?: {
      rootId?: string;
      parentId?: string;
      cursor?: string;
      limit?: number;
      q?: string;
    },
  ): Promise<StorageListResult> {
    const qs = new URLSearchParams();
    if (params?.rootId) qs.set("rootId", params.rootId);
    if (params?.parentId) qs.set("parentId", params.parentId);
    if (params?.cursor) qs.set("cursor", params.cursor);
    if (typeof params?.limit === "number") qs.set("limit", String(params.limit));
    if (params?.q) qs.set("query", params.q);
    const suffix = qs.toString() ? `?${qs.toString()}` : "";
    const raw = await this.request<Record<string, unknown>>(
      `/api/plugin-connections/${encodeURIComponent(connectionId)}/storage/entries${suffix}`,
      { method: "GET" },
    );
    return normalizeStorageListResult(raw, params?.rootId ?? "root");
  }

  getStorageThumbnailUrl(connectionId: string, itemId: string, rootId?: string): string {
    const qs = new URLSearchParams({ itemId });
    if (rootId) qs.set("rootId", rootId);
    return `${this.baseUrl}/api/plugin-connections/${encodeURIComponent(connectionId)}/storage/thumbnail?${qs.toString()}`;
  }

  async fetchStorageThumbnailBlobUrl(
    connectionId: string,
    itemId: string,
    rootId?: string,
    signal?: AbortSignal,
  ): Promise<string | null> {
    const url = this.getStorageThumbnailUrl(connectionId, itemId, rootId);
    try {
      const res = await this.fetchImpl(url, {
        method: "GET",
        headers: this.buildHeaders({ Accept: "image/*" }),
        credentials: "include",
        signal,
      });
      if (!res.ok) return null;
      const blob = await res.blob();
      if (!blob || blob.size === 0) return null;
      return URL.createObjectURL(blob);
    } catch {
      return null;
    }
  }

  async importStorageFiles(
    connectionId: string,
    items: StorageImportRequestItem[],
    signal?: AbortSignal,
  ): Promise<StorageImportBatchResult> {
    return this.request<StorageImportBatchResult>(
      `/api/plugin-connections/${encodeURIComponent(connectionId)}/storage/import`,
      {
        method: "POST",
        body: JSON.stringify({ items }),
        signal,
      },
    );
  }

  async getStorageBotAccess(connectionId: string): Promise<StorageBotAccessSnapshot> {
    const raw = await this.request<Record<string, unknown>>(
      `/api/plugin-connections/${encodeURIComponent(connectionId)}/storage/bot-access`,
      { method: "GET" },
    );
    return normalizeStorageBotAccess(raw, connectionId);
  }

  async replaceStorageBotAccess(
    connectionId: string,
    grants: Array<{
      botId: string;
      permissions: StoragePermission[];
      allowedScopes: StorageScope[];
      requireWriteApproval: boolean;
    }>,
  ): Promise<StorageBotAccessSnapshot> {
    const raw = await this.request<Record<string, unknown>>(
      `/api/plugin-connections/${encodeURIComponent(connectionId)}/storage/bot-access`,
      { method: "PUT", body: JSON.stringify({ grants }) },
    );
    return normalizeStorageBotAccess(raw, connectionId);
  }

  async patchStorageBotAccess(
    connectionId: string,
    botId: string,
    patch: {
      permissions: StoragePermission[];
      allowedScopes: StorageScope[];
      requireWriteApproval: boolean;
    },
  ): Promise<StorageBotAccessSnapshot> {
    const raw = await this.request<Record<string, unknown>>(
      `/api/plugin-connections/${encodeURIComponent(connectionId)}/storage/bot-access/${encodeURIComponent(botId)}`,
      { method: "PATCH", body: JSON.stringify(patch) },
    );
    return normalizeStorageBotAccess(raw, connectionId);
  }

  async approveApprovalRequest(
    approvalId: string,
    options?: {
      alwaysAllowTool?: boolean;
      alwaysAllowPlugin?: boolean;
      allowInRoutines?: boolean;
      grantMode?: import("./types").CredentialGrantMode;
      grantDurationSeconds?: number;
    },
  ): Promise<Record<string, unknown>> {
    const payload: Record<string, unknown> = {
      alwaysAllowTool: options?.alwaysAllowTool === true || options?.alwaysAllowPlugin === true,
      alwaysAllowPlugin: options?.alwaysAllowPlugin === true,
      allowInRoutines:
        options?.grantMode === "permanent" || options?.allowInRoutines === true,
    };
    if (options?.grantMode) {
      payload.grantMode = options.grantMode;
    }
    if (
      options?.grantMode === "temporary" &&
      typeof options.grantDurationSeconds === "number"
    ) {
      payload.grantDurationSeconds = options.grantDurationSeconds;
    }
    return this.request<Record<string, unknown>>(
      `/api/approvals/${encodeURIComponent(approvalId)}/approve`,
      {
        method: "POST",
        body: JSON.stringify(payload),
      },
    );
  }

  async denyApprovalRequest(approvalId: string): Promise<Record<string, unknown>> {
    return this.request<Record<string, unknown>>(
      `/api/approvals/${encodeURIComponent(approvalId)}/deny`,
      { method: "POST", body: JSON.stringify({}) },
    );
  }

  async listRoutineCredentialGrants(
    botId?: string,
  ): Promise<import("./types").RoutineCredentialGrant[]> {
    const qs = botId ? `?botId=${encodeURIComponent(botId)}` : "";
    const raw = await this.request<{ grants?: import("./types").RoutineCredentialGrant[] }>(
      `/api/credentials/routine-grants${qs}`,
      { method: "GET" },
    );
    return Array.isArray(raw.grants) ? raw.grants : [];
  }

  async revokeRoutineCredentialGrant(
    grantId: string,
  ): Promise<{ ok: boolean; revoked: boolean; id: string }> {
    return this.request<{ ok: boolean; revoked: boolean; id: string }>(
      `/api/credentials/routine-grants/${encodeURIComponent(grantId)}`,
      { method: "DELETE" },
    );
  }

  // Spec 005.1 — Bot & Group Inspector Settings, Identity History, Memory & Routines
  async getBotDetail(botId: string): Promise<BotSummary> {
    const raw = await this.request<{ bot: Record<string, unknown> }>(
      `/api/v0/bots/${encodeURIComponent(botId)}`,
      { method: "GET" },
    );
    return normalizeBotSummary(raw.bot);
  }

  async updateBot(botId: string, input: UpdateBotInput): Promise<BotSummary> {
    const raw = await this.request<{ bot: Record<string, unknown> }>(
      `/api/v0/bots/${encodeURIComponent(botId)}`,
      {
        method: "PATCH",
        body: JSON.stringify(input),
      },
    );
    return normalizeBotSummary(raw.bot);
  }

  async getProfile(): Promise<UserProfileView> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/profile", { method: "GET" });
    return normalizeUserProfile(raw);
  }

  async updateProfile(patch: {
    displayName?: string;
    addressName?: string;
  }): Promise<UserProfileView> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/profile", {
      method: "PATCH",
      body: JSON.stringify(patch),
    });
    return normalizeUserProfile(raw);
  }

  async uploadProfileAvatar(bytes: Uint8Array, mimeType: string): Promise<UserProfileView> {
    const res = await this.fetchImpl(`${this.baseUrl}/api/v0/profile/avatar`, {
      method: "PUT",
      credentials: "include",
      headers: this.buildHeaders({ "Content-Type": mimeType || "image/png" }),
      body: new Blob([bytes as BlobPart], { type: mimeType || "image/png" }),
    });
    if (res.status === 401) {
      this.onUnauthorized?.();
    }
    if (!res.ok) {
      throw new BotSeatApiError({
        code: "avatar_upload_failed",
        message: `HTTP ${res.status}`,
        status: res.status,
      });
    }
    return normalizeUserProfile((await res.json()) as Record<string, unknown>);
  }

  async deleteProfileAvatar(): Promise<UserProfileView> {
    const raw = await this.request<Record<string, unknown>>("/api/v0/profile/avatar", {
      method: "DELETE",
    });
    return normalizeUserProfile(raw);
  }

  async uploadBotAvatar(
    botId: string,
    bytes: Uint8Array,
    mimeType: string,
  ): Promise<BotSummary | null> {
    const res = await this.fetchImpl(
      `${this.baseUrl}/api/v0/bots/${encodeURIComponent(botId)}/avatar`,
      {
        method: "PUT",
        credentials: "include",
        headers: this.buildHeaders({ "Content-Type": mimeType || "image/png" }),
        body: new Blob([bytes as BlobPart], { type: mimeType || "image/png" }),
      },
    );
    if (res.status === 401) {
      this.onUnauthorized?.();
    }
    if (!res.ok) {
      throw new BotSeatApiError({
        code: "avatar_upload_failed",
        message: `HTTP ${res.status}`,
        status: res.status,
      });
    }
    const raw = (await res.json()) as { bot?: Record<string, unknown> };
    return raw.bot ? normalizeBotSummary(raw.bot) : null;
  }

  async deleteBotAvatar(botId: string): Promise<BotSummary | null> {
    const raw = await this.request<{ bot?: Record<string, unknown> }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/avatar`,
      { method: "DELETE" },
    );
    return raw.bot ? normalizeBotSummary(raw.bot) : null;
  }

  async listBotIdentityRevisions(botId: string): Promise<BotIdentityRevision[]> {
    const raw = await this.request<{ revisions?: unknown[] }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/identity/revisions`,
      { method: "GET" },
    );
    return (raw.revisions ?? []).map(normalizeIdentityRevision);
  }

  async getBotIdentityRevision(botId: string, revisionId: string): Promise<BotIdentityRevision> {
    const raw = await this.request<{ revision: unknown }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/identity/revisions/${encodeURIComponent(revisionId)}`,
      { method: "GET" },
    );
    return normalizeIdentityRevision(raw.revision);
  }

  async restoreBotIdentityRevision(
    botId: string,
    revisionId: string,
  ): Promise<{ revision: BotIdentityRevision; bot?: BotSummary }> {
    const raw = await this.request<{ revision: unknown; bot?: Record<string, unknown> }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/identity/revisions/${encodeURIComponent(revisionId)}/restore`,
      { method: "POST", body: JSON.stringify({}) },
    );
    return {
      revision: normalizeIdentityRevision(raw.revision),
      bot: raw.bot ? normalizeBotSummary(raw.bot) : undefined,
    };
  }

  async listBotMemories(botId: string): Promise<BotMemoryListResponse> {
    const raw = await this.request<{
      memories?: unknown[];
      revision?: number;
      total?: number;
      limit?: number;
    }>(`/api/v0/bots/${encodeURIComponent(botId)}/memories`, { method: "GET" });
    const memories = (raw.memories ?? []).map(normalizeMemoryEntry);
    return {
      memories,
      revision: typeof raw.revision === "number" ? raw.revision : 0,
      total: typeof raw.total === "number" ? raw.total : memories.length,
      limit: typeof raw.limit === "number" ? raw.limit : 1000,
    };
  }

  async createBotMemory(
    botId: string,
    input: BotMemoryCreateInput,
  ): Promise<BotMemoryMutationResult> {
    const raw = await this.request<{
      memory?: unknown;
      duplicate?: boolean;
      snapshotId?: string | null;
    }>(`/api/v0/bots/${encodeURIComponent(botId)}/memories`, {
      method: "POST",
      body: JSON.stringify({
        fact: input.content,
        tier: input.kind,
        ...(input.reason?.trim() ? { reason: input.reason.trim() } : {}),
      }),
    });
    return {
      memory: raw.memory ? normalizeMemoryEntry(raw.memory) : undefined,
      duplicate: raw.duplicate === true,
      snapshotId: raw.snapshotId ?? null,
    };
  }

  async updateBotMemory(
    botId: string,
    memoryId: string,
    input: BotMemoryUpdateInput,
  ): Promise<BotMemoryMutationResult> {
    const raw = await this.request<{ memory?: unknown; snapshotId?: string | null }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/memories/${encodeURIComponent(memoryId)}`,
      {
        method: "PATCH",
        body: JSON.stringify({
          fact: input.content,
          tier: input.kind,
          ...(input.expectedFactHash ? { expectedFactHash: input.expectedFactHash } : {}),
          ...(input.reason?.trim() ? { reason: input.reason.trim() } : {}),
        }),
      },
    );
    return {
      memory: raw.memory ? normalizeMemoryEntry(raw.memory) : undefined,
      snapshotId: raw.snapshotId ?? null,
    };
  }

  async deleteBotMemory(botId: string, memoryId: string): Promise<void> {
    await this.request(
      `/api/v0/bots/${encodeURIComponent(botId)}/memories/${encodeURIComponent(memoryId)}`,
      { method: "DELETE" },
    );
  }

  async clearBotMemories(botId: string): Promise<void> {
    await this.request(`/api/v0/bots/${encodeURIComponent(botId)}/memories`, {
      method: "DELETE",
    });
  }

  async listBotMemorySnapshots(botId: string): Promise<BotMemorySnapshotSummary[]> {
    const raw = await this.request<{ snapshots?: unknown[] }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/memory-snapshots`,
      { method: "GET" },
    );
    return (raw.snapshots ?? []).map(normalizeMemorySnapshotSummary);
  }

  async getBotMemorySnapshot(botId: string, snapshotId: string): Promise<BotMemorySnapshotDetail> {
    const raw = await this.request<{ snapshot: unknown; currentActiveFacts?: unknown[] }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/memory-snapshots/${encodeURIComponent(snapshotId)}`,
      { method: "GET" },
    );
    const base = normalizeMemorySnapshotSummary(raw.snapshot);
    const snapObj = asRecord(raw.snapshot);
    return {
      ...base,
      facts: Array.isArray(snapObj.facts) ? snapObj.facts.map(normalizeSnapshotFact) : [],
      currentActiveFacts: Array.isArray(raw.currentActiveFacts)
        ? raw.currentActiveFacts.map(normalizeSnapshotFact)
        : [],
    };
  }

  async restoreBotMemorySnapshot(botId: string, snapshotId: string): Promise<void> {
    await this.request(
      `/api/v0/bots/${encodeURIComponent(botId)}/memory-snapshots/${encodeURIComponent(snapshotId)}/restore`,
      { method: "POST", body: JSON.stringify({}) },
    );
  }

  async getBotMemoryCuration(botId: string): Promise<BotMemoryCurationView> {
    const raw = await this.request<{ curation: unknown }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/memory-curation`,
      { method: "GET" },
    );
    return normalizeMemoryCuration(raw.curation, botId);
  }

  async updateBotMemoryCuration(
    botId: string,
    patch: { enabled?: boolean; scheduleTime?: string; applyMode?: BotDreamApplyMode },
  ): Promise<BotMemoryCurationView> {
    const raw = await this.request<{ curation: unknown }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/memory-curation`,
      {
        method: "PATCH",
        body: JSON.stringify(patch),
      },
    );
    return normalizeMemoryCuration(raw.curation, botId);
  }

  async runBotMemoryCuration(botId: string): Promise<BotMemoryCurationRunResult> {
    const raw = await this.request<{
      runId?: string;
      status?: string;
      skipReason?: string | null;
      queued?: boolean;
      curation?: unknown;
    }>(`/api/v0/bots/${encodeURIComponent(botId)}/memory-curation/run`, {
      method: "POST",
      body: JSON.stringify({}),
    });
    return {
      runId: String(raw.runId ?? ""),
      status: String(raw.status ?? "deferred"),
      skipReason: raw.skipReason ?? null,
      queued: raw.queued === true,
      curation: normalizeMemoryCuration(raw.curation, botId),
    };
  }

  async listBotDreams(botId: string): Promise<BotDream[]> {
    const raw = await this.request<{ dreams?: unknown[] }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/dreams`,
      { method: "GET" },
    );
    return (raw.dreams ?? []).map((d) => normalizeBotDream(d, botId));
  }

  async getBotDream(botId: string, dreamId: string): Promise<BotDream> {
    const raw = await this.request<{ dream?: unknown }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/dreams/${encodeURIComponent(dreamId)}`,
      { method: "GET" },
    );
    return normalizeBotDream(raw.dream, botId);
  }

  async reviewBotDream(
    botId: string,
    dreamId: string,
    input: BotDreamReviewInput,
  ): Promise<BotDreamReviewResult> {
    const raw = await this.request<{ dream?: unknown; curation?: unknown }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/dreams/${encodeURIComponent(dreamId)}/review`,
      { method: "POST", body: JSON.stringify(input) },
    );
    return {
      dream: normalizeBotDream(raw.dream, botId),
      curation: raw.curation ? normalizeMemoryCuration(raw.curation, botId) : undefined,
    };
  }

  async updateGroupProfile(
    channelId: string,
    input: { name?: string; description?: string },
  ): Promise<void> {
    await this.request(`/api/v0/channels/${encodeURIComponent(channelId)}/profile`, {
      method: "PATCH",
      body: JSON.stringify(input),
    });
  }

  async uploadGroupAvatar(
    channelId: string,
    bytes: Uint8Array,
    mimeType = "image/png",
  ): Promise<void> {
    const res = await this.fetchImpl(
      `${this.baseUrl}/api/v0/channels/${encodeURIComponent(channelId)}/avatar`,
      {
        method: "PUT",
        credentials: "include",
        headers: this.buildHeaders({ "Content-Type": mimeType }),
        body: new Blob([bytes as BlobPart], { type: mimeType }),
      },
    );
    if (res.status === 401) {
      this.onUnauthorized?.();
    }
    if (!res.ok) {
      throw new BotSeatApiError({
        code: "group_avatar_upload_failed",
        message: `HTTP ${res.status}`,
        status: res.status,
      });
    }
  }

  async deleteGroup(channelId: string): Promise<void> {
    await this.request(`/api/v0/channels/${encodeURIComponent(channelId)}`, {
      method: "DELETE",
    });
  }

  async deleteGroupAvatar(channelId: string): Promise<void> {
    await this.request(`/api/v0/channels/${encodeURIComponent(channelId)}/avatar`, {
      method: "DELETE",
    });
  }

  async updateGroupMembers(
    channelId: string,
    memberBotIds: string[],
    coordinatorBotId?: string | null,
  ): Promise<string[]> {
    const raw = await this.request<{ members?: Array<{ botId?: string }> }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/members`,
      {
        method: "PUT",
        body: JSON.stringify({
          memberBotIds,
          ...(coordinatorBotId ? { coordinatorBotId } : {}),
        }),
      },
    );
    return (raw.members ?? []).map((m) => String(m.botId ?? "")).filter(Boolean);
  }

  async updateGroupCoordination(
    channelId: string,
    input: GroupCoordinationUpdateInput,
  ): Promise<void> {
    await this.request(`/api/v0/channels/${encodeURIComponent(channelId)}/coordination`, {
      method: "PATCH",
      body: JSON.stringify(input),
    });
  }

  async setChannelNotificationMute(channelId: string, muted: boolean): Promise<void> {
    await this.request(`/api/v0/channels/${encodeURIComponent(channelId)}/notification-mute`, {
      method: "PATCH",
      body: JSON.stringify({ muted }),
    });
  }

  async getGroupTasksSummary(
    channelId: string,
    signal?: AbortSignal,
  ): Promise<GroupTasksSummaryView> {
    const raw = await this.request<{
      goal?: { title?: string; criteria?: string | null; status?: string | null } | null;
      counts?: { open?: number; inProgress?: number; done?: number };
      summary?: { open?: number; inProgress?: number; done?: number };
    }>(`/api/v0/channels/${encodeURIComponent(channelId)}/tasks`, { method: "GET", signal });
    const counts = raw.counts ?? raw.summary;
    return {
      goal: raw.goal
        ? {
            title: String(raw.goal.title ?? ""),
            criteria: raw.goal.criteria ?? null,
            status: raw.goal.status ?? null,
          }
        : null,
      openCount: counts?.open ?? 0,
      inProgressCount: counts?.inProgress ?? 0,
      doneCount: counts?.done ?? 0,
    };
  }

  async getRoutineDetail(routineId: string): Promise<BotRoutine> {
    const raw = await this.request<{ routine?: unknown }>(
      `/api/v0/routines/${encodeURIComponent(routineId)}`,
      { method: "GET" },
    );
    return normalizeBotRoutineDetail(raw.routine ?? raw);
  }

  async createBotRoutine(
    botId: string,
    input: CreateOrUpdateRoutineInput,
  ): Promise<BotRoutine> {
    const payload = {
      ...input,
      ...(input.cronExpressions ? { schedules: input.cronExpressions } : {}),
    };
    const raw = await this.request<{ routine?: unknown }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/routines`,
      { method: "POST", body: JSON.stringify(payload) },
    );
    return normalizeBotRoutineDetail(raw.routine ?? raw);
  }

  async createGroupRoutine(
    channelId: string,
    input: CreateOrUpdateRoutineInput,
  ): Promise<BotRoutine> {
    const payload = {
      ...input,
      ...(input.cronExpressions ? { schedules: input.cronExpressions } : {}),
    };
    const raw = await this.request<{ routine?: unknown }>(
      `/api/v0/channels/${encodeURIComponent(channelId)}/routines`,
      { method: "POST", body: JSON.stringify(payload) },
    );
    return normalizeBotRoutineDetail(raw.routine ?? raw);
  }

  async updateRoutine(
    routineId: string,
    input: Partial<CreateOrUpdateRoutineInput>,
  ): Promise<BotRoutine> {
    const payload = {
      ...input,
      ...(input.cronExpressions ? { schedules: input.cronExpressions } : {}),
    };
    const raw = await this.request<{ routine?: unknown }>(
      `/api/v0/routines/${encodeURIComponent(routineId)}`,
      { method: "PATCH", body: JSON.stringify(payload) },
    );
    return normalizeBotRoutineDetail(raw.routine ?? raw);
  }

  async deleteRoutine(routineId: string): Promise<void> {
    await this.request(`/api/v0/routines/${encodeURIComponent(routineId)}`, {
      method: "DELETE",
    });
  }

  async listRoutineExecutions(routineId: string): Promise<RoutineExecutionView[]> {
    const raw = await this.request<{ executions?: unknown[] }>(
      `/api/v0/routines/${encodeURIComponent(routineId)}/executions`,
      { method: "GET" },
    );
    return (raw.executions ?? []).map((item) => {
      const r = asRecord(item);
      return {
        id: String(r.id ?? ""),
        status: String(r.status ?? "completed"),
        startedAt: String(r.startedAt ?? r.createdAt ?? new Date().toISOString()),
        finishedAt: typeof r.finishedAt === "string" ? r.finishedAt : null,
        error: typeof r.error === "string" ? r.error : null,
      };
    });
  }

  async getRoutineWebhook(routineId: string): Promise<RoutineWebhookDetail | null> {
    try {
      const raw = await this.request<Record<string, unknown>>(
        `/api/v0/routines/${encodeURIComponent(routineId)}/webhook`,
        { method: "GET" },
      );
      return normalizeRoutineWebhookDetail(raw);
    } catch (err) {
      if (err instanceof BotSeatApiError && err.status === 404) {
        return null;
      }
      throw err;
    }
  }

  async rotateRoutineWebhook(routineId: string): Promise<RoutineWebhookDetail> {
    const raw = await this.request<Record<string, unknown>>(
      `/api/v0/routines/${encodeURIComponent(routineId)}/webhook/rotate`,
      { method: "POST", body: JSON.stringify({}) },
    );
    return normalizeRoutineWebhookDetail(raw);
  }

  async listAutomationWebhooks(): Promise<AutomationWebhookSubscription[]> {
    const raw = await this.request<{ webhooks?: unknown[] }>(
      "/api/v0/server-settings/automation-webhooks",
      { method: "GET" },
    );
    return (raw.webhooks ?? []).map(normalizeAutomationWebhookSubscription);
  }

  async createAutomationWebhook(
    input: CreateAutomationWebhookInput,
  ): Promise<{ webhook: AutomationWebhookSubscription; secret: string }> {
    const raw = await this.request<{ webhook?: unknown; secret?: string }>(
      "/api/v0/server-settings/automation-webhooks",
      { method: "POST", body: JSON.stringify(input) },
    );
    return {
      webhook: normalizeAutomationWebhookSubscription(raw.webhook ?? {}),
      secret: typeof raw.secret === "string" ? raw.secret : "",
    };
  }

  async updateAutomationWebhook(
    webhookId: string,
    input: UpdateAutomationWebhookInput,
  ): Promise<AutomationWebhookSubscription> {
    const raw = await this.request<{ webhook?: unknown }>(
      `/api/v0/server-settings/automation-webhooks/${encodeURIComponent(webhookId)}`,
      { method: "PATCH", body: JSON.stringify(input) },
    );
    return normalizeAutomationWebhookSubscription(raw.webhook ?? raw);
  }

  async deleteAutomationWebhook(webhookId: string): Promise<void> {
    await this.request(
      `/api/v0/server-settings/automation-webhooks/${encodeURIComponent(webhookId)}`,
      { method: "DELETE" },
    );
  }

  async listBotTasks(
    botId: string,
    options?: { includeCompleted?: boolean; limit?: number },
  ): Promise<BotTaskView[]> {
    const params = new URLSearchParams();
    params.set("includeCompleted", String(options?.includeCompleted ?? true));
    params.set("limit", String(options?.limit ?? 20));
    const raw = await this.request<{ tasks?: BotTaskView[] }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks?${params.toString()}`,
      { method: "GET" },
    );
    return Array.isArray(raw.tasks) ? raw.tasks : [];
  }

  async createQuickTask(
    botId: string,
    input: CreateQuickTaskInput,
  ): Promise<CreateQuickTaskResult> {
    return this.request<CreateQuickTaskResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks`,
      {
        method: "POST",
        body: JSON.stringify({
          prompt: input.prompt,
          clientId: input.clientId,
          ...(input.originChannelId ? { originChannelId: input.originChannelId } : {}),
          ...(input.title ? { title: input.title } : {}),
          ...(input.subagentType ? { subagentType: input.subagentType } : {}),
          deliveryMode: "panel",
        }),
      },
    );
  }

  async getBotTask(botId: string, taskId: string): Promise<BotTaskDetailView> {
    const raw = await this.request<{ task: BotTaskDetailView }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks/${encodeURIComponent(taskId)}`,
      { method: "GET" },
    );
    return raw.task;
  }

  async sendBotTaskMessage(
    botId: string,
    taskId: string,
    input: { content: string; clientId: string; generation?: number },
  ): Promise<PostBotTaskMessageResult> {
    return this.request<PostBotTaskMessageResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks/${encodeURIComponent(taskId)}/messages`,
      {
        method: "POST",
        body: JSON.stringify(input),
      },
    );
  }

  async stopBotTask(
    botId: string,
    taskId: string,
    input?: { generation?: number },
  ): Promise<StopBotTaskResult> {
    return this.request<StopBotTaskResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks/${encodeURIComponent(taskId)}/stop`,
      {
        method: "POST",
        body: JSON.stringify(input ?? {}),
      },
    );
  }

  async markBotTaskViewed(
    botId: string,
    taskId: string,
    input?: { generation?: number },
  ): Promise<BotTaskDetailView> {
    const raw = await this.request<{ task: BotTaskDetailView }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks/${encodeURIComponent(taskId)}/view`,
      {
        method: "POST",
        body: JSON.stringify(input ?? {}),
      },
    );
    return raw.task;
  }

  async shareBotTaskResult(
    botId: string,
    taskId: string,
    input?: { generation?: number },
  ): Promise<ShareBotTaskResult> {
    return this.request<ShareBotTaskResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks/${encodeURIComponent(taskId)}/share`,
      {
        method: "POST",
        body: JSON.stringify(input ?? {}),
      },
    );
  }

  async deleteBotTask(
    botId: string,
    taskId: string,
  ): Promise<{ deleted: boolean; taskId: string }> {
    return this.request<{ deleted: boolean; taskId: string }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks/${encodeURIComponent(taskId)}`,
      {
        method: "DELETE",
      },
    );
  }

  async clearFinishedBotTasks(
    botId: string,
  ): Promise<{ deletedIds: string[]; deletedCount: number }> {
    return this.request<{ deletedIds: string[]; deletedCount: number }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/tasks`,
      {
        method: "DELETE",
      },
    );
  }

  async listSideChats(botId: string): Promise<SideChatView[]> {
    const raw = await this.request<{ sideChats?: SideChatView[] }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/side-chats`,
      { method: "GET" },
    );
    return Array.isArray(raw.sideChats) ? raw.sideChats : [];
  }

  async createSideChat(
    botId: string,
    input: CreateSideChatInput,
  ): Promise<CreateSideChatResult> {
    return this.request<CreateSideChatResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/side-chats`,
      {
        method: "POST",
        body: JSON.stringify({
          clientId: input.clientId,
          ...(input.name ? { name: input.name } : {}),
          ...(input.initialMessage ? { initialMessage: input.initialMessage } : {}),
          deliveryMode: "panel",
        }),
      },
    );
  }

  async updateSideChat(
    botId: string,
    channelId: string,
    input: { name?: string; isOpen?: boolean },
  ): Promise<SideChatView> {
    const raw = await this.request<{ sideChat: SideChatView }>(
      `/api/v0/bots/${encodeURIComponent(botId)}/side-chats/${encodeURIComponent(channelId)}`,
      {
        method: "PATCH",
        body: JSON.stringify(input),
      },
    );
    return raw.sideChat;
  }

  async deleteSideChat(botId: string, channelId: string): Promise<DeleteSideChatResult> {
    return this.request<DeleteSideChatResult>(
      `/api/v0/bots/${encodeURIComponent(botId)}/side-chats/${encodeURIComponent(channelId)}`,
      { method: "DELETE" },
    );
  }
}

function normalizeUserProfile(raw: Record<string, unknown>): UserProfileView {
  const username = typeof raw.username === "string" ? raw.username : null;
  const displayName =
    typeof raw.displayName === "string" && raw.displayName.trim()
      ? raw.displayName
      : (username ?? "");
  return {
    id: String(raw.id ?? ""),
    username,
    displayName,
    addressName:
      typeof raw.addressName === "string" && raw.addressName.trim() ? raw.addressName : null,
    hasAvatar: raw.hasAvatar === true,
    avatarUrl: typeof raw.avatarUrl === "string" ? raw.avatarUrl : null,
    editable: raw.editable !== false,
  };
}

function normalizeBotSummary(raw: Record<string, unknown>): BotSummary {
  const modelRaw = raw.model && typeof raw.model === "object" ? asRecord(raw.model) : null;
  const effRaw =
    raw.effectiveModel && typeof raw.effectiveModel === "object"
      ? asRecord(raw.effectiveModel)
      : null;
  const notifyLevel = typeof raw.notifyLevel === "string" ? raw.notifyLevel : "every_message";
  return {
    id: String(raw.id ?? ""),
    dmChannelId: typeof raw.dmChannelId === "string" ? raw.dmChannelId : null,
    name: String(raw.name ?? ""),
    title: typeof raw.title === "string" ? raw.title : null,
    description: typeof raw.description === "string" ? raw.description : null,
    instructions: typeof raw.instructions === "string" ? raw.instructions : "",
    voice: typeof raw.voice === "string" ? raw.voice : null,
    environmentMode:
      typeof raw.environmentMode === "string"
        ? raw.environmentMode
        : typeof raw.environment_mode === "string"
          ? raw.environment_mode
          : null,
    targetComputerId:
      typeof raw.targetComputerId === "string"
        ? raw.targetComputerId
        : typeof raw.assignedComputerId === "string"
          ? raw.assignedComputerId
          : null,
    isPrimary: raw.isPrimary === true,
    status: typeof raw.status === "string" ? raw.status : "active",
    spaceType: raw.spaceType === "enterprise" ? "enterprise" : "personal",
    enterpriseLifecycle:
      typeof raw.enterpriseLifecycle === "string" ? raw.enterpriseLifecycle : "active",
    ownershipEpoch: typeof raw.ownershipEpoch === "number" ? raw.ownershipEpoch : 1,
    icon: typeof raw.icon === "string" ? raw.icon : null,
    color: typeof raw.color === "string" ? raw.color : null,
    hasAvatar: raw.hasAvatar === true || Boolean(raw.avatarUrl),
    avatarUrl: typeof raw.avatarUrl === "string" ? raw.avatarUrl : null,
    imageGenerationEnabled:
      typeof raw.imageGenerationEnabled === "boolean" ? raw.imageGenerationEnabled : true,
    notificationsEnabled:
      typeof raw.notificationsEnabled === "boolean"
        ? raw.notificationsEnabled
        : notifyLevel !== "off",
    notifyLevel,
    model:
      modelRaw && typeof modelRaw.providerId === "string" && typeof modelRaw.modelId === "string"
        ? {
            providerId: modelRaw.providerId,
            modelId: modelRaw.modelId,
            reasoning: typeof modelRaw.reasoning === "string" ? modelRaw.reasoning : null,
          }
        : null,
    effectiveModel:
      effRaw && typeof effRaw.providerId === "string" && typeof effRaw.modelId === "string"
        ? {
            providerId: effRaw.providerId,
            modelId: effRaw.modelId,
            reasoning: typeof effRaw.reasoning === "string" ? effRaw.reasoning : null,
          }
        : null,
    inferenceFallback: Boolean(raw.inferenceFallback),
    updatedAt: typeof raw.updatedAt === "string" ? raw.updatedAt : new Date().toISOString(),
  };
}

function normalizeIdentityRevision(raw: unknown): BotIdentityRevision {
  const r = asRecord(raw);
  const content = typeof r.content === "string" ? r.content : "";
  return {
    id: String(r.id ?? ""),
    botId: String(r.botId ?? r.bot_id ?? ""),
    source: typeof r.source === "string" ? r.source : "owner",
    content,
    charCount:
      typeof r.charCount === "number"
        ? r.charCount
        : typeof r.char_count === "number"
          ? r.char_count
          : content.length,
    restoredFromId:
      typeof r.restoredFromId === "string"
        ? r.restoredFromId
        : typeof r.restored_from_id === "string"
          ? r.restored_from_id
          : null,
    createdAt:
      typeof r.createdAt === "string"
        ? r.createdAt
        : typeof r.created_at === "string"
          ? r.created_at
          : new Date().toISOString(),
  };
}

function normalizeMemoryEntry(raw: unknown): BotMemoryEntry {
  const r = asRecord(raw);
  const rawTier = typeof r.tier === "string" ? r.tier : typeof r.kind === "string" ? r.kind : "profile";
  const tier = rawTier === "log" ? "log" : rawTier === "note" ? "note" : "profile";
  const createdAt =
    typeof r.createdAt === "string"
      ? r.createdAt
      : typeof r.created_at === "string"
        ? r.created_at
        : new Date().toISOString();
  const updatedAt =
    typeof r.updatedAt === "string"
      ? r.updatedAt
      : typeof r.updated_at === "string"
        ? r.updated_at
        : createdAt;
  return {
    id: String(r.id ?? ""),
    logicalId: String(r.logicalId ?? r.logical_id ?? r.id ?? ""),
    fact: String(r.fact ?? r.content ?? ""),
    factHash: String(r.factHash ?? r.fact_hash ?? ""),
    tier,
    origin: typeof r.origin === "string" ? r.origin : "tool",
    createdAt,
    updatedAt,
  };
}

function normalizeSnapshotFact(raw: unknown): MemorySnapshotFact {
  const r = asRecord(raw);
  const rawTier = typeof r.tier === "string" ? r.tier : "profile";
  const tier = rawTier === "log" ? "log" : rawTier === "note" ? "note" : "profile";
  return {
    logicalId: String(r.logicalId ?? r.logical_id ?? r.id ?? ""),
    tier,
    fact: String(r.fact ?? ""),
    origin: typeof r.origin === "string" ? r.origin : undefined,
    erased: r.erased === true,
  };
}

function normalizeSnapshotChange(raw: unknown): MemorySnapshotChange {
  const r = asRecord(raw);
  const fromObj = r.from && typeof r.from === "object" ? asRecord(r.from) : null;
  return {
    action: String(r.action ?? r.op ?? "add"),
    logicalId:
      typeof r.logicalId === "string"
        ? r.logicalId
        : typeof r.logical_id === "string"
          ? r.logical_id
          : undefined,
    tier:
      r.tier === "log" || r.tier === "note" || r.tier === "profile" ? r.tier : undefined,
    fact: typeof r.fact === "string" ? r.fact : null,
    previousFact:
      typeof r.previousFact === "string"
        ? r.previousFact
        : typeof r.previous_fact === "string"
          ? r.previous_fact
          : typeof fromObj?.fact === "string"
            ? fromObj.fact
            : null,
    reason: typeof r.reason === "string" ? r.reason : null,
    erased: r.erased === true,
    restoredFromSeq:
      typeof r.restoredFromSeq === "number"
        ? r.restoredFromSeq
        : typeof r.restored_from_seq === "number"
          ? r.restored_from_seq
          : null,
  };
}

function normalizeMemorySnapshotSummary(raw: unknown): BotMemorySnapshotSummary {
  const r = asRecord(raw);
  const changes = Array.isArray(r.changes) ? r.changes.map(normalizeSnapshotChange) : [];
  return {
    id: String(r.id ?? ""),
    seq: typeof r.seq === "number" ? r.seq : 0,
    kind: typeof r.kind === "string" ? r.kind : "rolling",
    source: typeof r.source === "string" ? r.source : "owner",
    factCount:
      typeof r.factCount === "number"
        ? r.factCount
        : typeof r.fact_count === "number"
          ? r.fact_count
          : 0,
    changes,
    createdAt:
      typeof r.createdAt === "string"
        ? r.createdAt
        : typeof r.created_at === "string"
          ? r.created_at
          : new Date().toISOString(),
    expiresAt:
      typeof r.expiresAt === "string"
        ? r.expiresAt
        : typeof r.expires_at === "string"
          ? r.expires_at
          : null,
  };
}

function normalizeMemoryCuration(raw: unknown, fallbackBotId: string): BotMemoryCurationView {
  const r = asRecord(raw);
  const scheduleTime =
    typeof r.scheduleTime === "string" && r.scheduleTime
      ? r.scheduleTime
      : typeof r.schedule_time === "string" && r.schedule_time
        ? r.schedule_time
        : typeof r.time === "string" && r.time
          ? r.time
          : "03:00";
  return {
    botId:
      typeof r.botId === "string"
        ? r.botId
        : typeof r.bot_id === "string"
          ? r.bot_id
          : fallbackBotId,
    enabled: r.enabled !== false,
    scheduleTime,
    timeZone:
      typeof r.timeZone === "string" && r.timeZone
        ? r.timeZone
        : typeof r.time_zone === "string" && r.time_zone
          ? r.time_zone
          : "UTC",
    nextRunAt:
      typeof r.nextRunAt === "string"
        ? r.nextRunAt
        : typeof r.next_run_at === "string"
          ? r.next_run_at
          : null,
    activeRunId:
      typeof r.activeRunId === "string"
        ? r.activeRunId
        : typeof r.active_run_id === "string"
          ? r.active_run_id
          : null,
    lastRunAt:
      typeof r.lastRunAt === "string"
        ? r.lastRunAt
        : typeof r.last_run_at === "string"
          ? r.last_run_at
          : null,
    lastStatus:
      typeof r.lastStatus === "string"
        ? r.lastStatus
        : typeof r.last_status === "string"
          ? r.last_status
          : null,
    lastSkipReason:
      typeof r.lastSkipReason === "string"
        ? r.lastSkipReason
        : typeof r.last_skip_reason === "string"
          ? r.last_skip_reason
          : null,
    lastError:
      typeof r.lastError === "string"
        ? r.lastError
        : typeof r.last_error === "string"
          ? r.last_error
          : null,
    applyMode: (r.applyMode ?? r.apply_mode) === "review" ? "review" : "auto",
    pendingReviewRunId:
      typeof r.pendingReviewRunId === "string"
        ? r.pendingReviewRunId
        : typeof r.pending_review_run_id === "string"
          ? r.pending_review_run_id
          : null,
    lastDream:
      r.lastDream && typeof r.lastDream === "object"
        ? normalizeBotDream(r.lastDream, fallbackBotId)
        : null,
  };
}

function normalizeDreamOperation(raw: unknown, index: number): BotDreamOperation {
  const r = asRecord(raw);
  const logicalId = r.logicalId ?? r.logical_id;
  return {
    id: typeof r.id === "string" && r.id ? r.id : `op-${index + 1}`,
    action: typeof r.action === "string" ? r.action : "add",
    logicalId: typeof logicalId === "string" ? logicalId : null,
    fact: typeof r.fact === "string" ? r.fact : "",
    tier: typeof r.tier === "string" ? r.tier : null,
    reason: typeof r.reason === "string" ? r.reason : null,
    status: typeof r.status === "string" ? r.status : "applied",
  };
}

function normalizeBotDream(raw: unknown, fallbackBotId: string): BotDream {
  const r = asRecord(raw);
  const str = (...vals: unknown[]): string | null => {
    for (const v of vals) if (typeof v === "string" && v) return v;
    return null;
  };
  const num = (...vals: unknown[]): number => {
    for (const v of vals) if (typeof v === "number" && Number.isFinite(v)) return v;
    return 0;
  };
  const review = str(r.review);
  return {
    id: String(r.id ?? ""),
    botId: str(r.botId, r.bot_id) ?? fallbackBotId,
    status: str(r.status) ?? "completed",
    trigger: str(r.trigger) ?? "scheduled",
    applyMode: (r.applyMode ?? r.apply_mode) === "review" ? "review" : "auto",
    review:
      review === "pending" || review === "applied" || review === "discarded" ? review : null,
    reviewedAt: str(r.reviewedAt, r.reviewed_at),
    startedAt: str(r.startedAt, r.started_at, r.createdAt) ?? new Date(0).toISOString(),
    finishedAt: str(r.finishedAt, r.finished_at),
    sessionsReviewed: num(r.sessionsReviewed, r.sessions_reviewed),
    messagesReviewed: num(r.messagesReviewed, r.messages_reviewed),
    factsBefore: num(r.factsBefore, r.facts_before),
    summary: str(r.summary),
    operations: Array.isArray(r.operations) ? r.operations.map(normalizeDreamOperation) : [],
    preSnapshotId: str(r.preSnapshotId, r.pre_snapshot_id),
    preSnapshotExpiresAt: str(r.preSnapshotExpiresAt, r.pre_snapshot_expires_at),
    error: str(r.error),
  };
}

function normalizeRoutineWebhookDetail(raw: unknown): RoutineWebhookDetail {
  const r = asRecord(raw);
  const bearerToken =
    typeof r.bearerToken === "string"
      ? r.bearerToken
      : typeof r.key === "string"
        ? r.key
        : null;
  return {
    webhookId: String(r.webhookId ?? r.id ?? ""),
    routineId: String(r.routineId ?? ""),
    sourceKind: typeof r.sourceKind === "string" ? r.sourceKind : "generic",
    publicUrl: typeof r.publicUrl === "string" ? r.publicUrl : null,
    callbackUrl: String(r.callbackUrl ?? ""),
    legacyCallbackUrl: typeof r.legacyCallbackUrl === "string" ? r.legacyCallbackUrl : null,
    authorizationHeader:
      typeof r.authorizationHeader === "string"
        ? r.authorizationHeader
        : bearerToken
          ? `Bearer ${bearerToken}`
          : null,
    bearerToken,
    key: bearerToken,
    enabled: r.enabled !== false,
    status: typeof r.status === "string" ? r.status : r.enabled === false ? "paused" : "connected",
    statusMessage: typeof r.statusMessage === "string" ? r.statusMessage : null,
    lastTriggeredAt: typeof r.lastTriggeredAt === "string" ? r.lastTriggeredAt : null,
  };
}

function normalizeAutomationWebhookSubscription(raw: unknown): AutomationWebhookSubscription {
  const r = asRecord(raw);
  const cfg = asRecord(r.configuration);
  return {
    id: String(r.id ?? ""),
    sourceKind: typeof r.sourceKind === "string" ? r.sourceKind : "generic",
    name: String(r.name ?? ""),
    routineId: String(r.routineId ?? ""),
    routineName: typeof r.routineName === "string" ? r.routineName : null,
    botId: typeof r.botId === "string" ? r.botId : null,
    botName: typeof r.botName === "string" && r.botName.trim() ? r.botName.trim() : null,
    channelId: typeof r.channelId === "string" ? r.channelId : null,
    channelName:
      typeof r.channelName === "string" && r.channelName.trim() ? r.channelName.trim() : null,
    callbackUrl: String(r.callbackUrl ?? ""),
    configuration: cfg,
    status: typeof r.status === "string" ? r.status : r.enabled === false ? "paused" : "connected",
    statusMessage: typeof r.statusMessage === "string" ? r.statusMessage : null,
    hasSigningSecret: r.hasSigningSecret !== false,
    enabled: r.enabled !== false,
    lastTriggeredAt: typeof r.lastTriggeredAt === "string" ? r.lastTriggeredAt : null,
    createdAt: typeof r.createdAt === "string" ? r.createdAt : null,
  };
}

function normalizeBotRoutineDetail(raw: unknown): BotRoutine {
  const r = asRecord(raw);
  const rawKind = r.scheduleKind ?? r.schedule_kind;
  const scheduleKind = rawKind === "interval" || rawKind === "event" ? rawKind : "cron";
  const cronList = r.cronExpressions ?? r.cron_expressions;
  const cronSingle = r.cronExpression ?? r.cron_expression;
  const rawTrigger = r.triggerConfig ?? r.trigger_config;
  const triggerConfig =
    rawTrigger && typeof rawTrigger === "object" && !Array.isArray(rawTrigger)
      ? (rawTrigger as Record<string, unknown>)
      : null;
  return {
    id: String(r.id ?? ""),
    name: String(r.name ?? ""),
    prompt: typeof r.prompt === "string" ? r.prompt : "",
    scheduleKind,
    cronExpressions: Array.isArray(cronList)
      ? cronList.map(String)
      : typeof cronSingle === "string" && cronSingle
        ? [cronSingle]
        : [],
    intervalSeconds:
      typeof r.intervalSeconds === "number"
        ? r.intervalSeconds
        : typeof r.interval_seconds === "number"
          ? r.interval_seconds
          : null,
    triggerConfig,
    enabled: r.enabled !== false,
    nextRunAt:
      typeof r.nextRunAt === "string"
        ? r.nextRunAt
        : typeof r.next_run_at === "string"
          ? r.next_run_at
          : null,
    lastRunAt:
      typeof r.lastRunAt === "string"
        ? r.lastRunAt
        : typeof r.last_run_at === "string"
          ? r.last_run_at
          : null,
  };
}

const PLUGIN_SOURCES: readonly PluginItem["source"][] = [
  "marketplace",
  "mcp",
  "pipedream",
  "composio",
  "openapi",
  "enterprise_private",
];
const PLUGIN_AUTH_KINDS: readonly PluginItem["authKind"][] = ["oauth", "qr", "api_key", "none"];

/** Map the server catalog entry (`key`, localized `name`, `installed`, ...) onto `PluginItem`. */
function normalizePluginItem(raw: unknown): PluginItem {
  const r = (raw ?? {}) as Record<string, unknown>;
  const str = (v: unknown) => (typeof v === "string" ? v : "");
  const num = (v: unknown) => (typeof v === "number" && Number.isFinite(v) ? v : undefined);
  // The server ships `{ en, zhCn }` objects; older/demo payloads use plain strings.
  const localized = (v: unknown): { zh: string; en: string } => {
    if (typeof v === "string") return { zh: v, en: v };
    const o = (v ?? {}) as Record<string, unknown>;
    const en = str(o.en);
    return { zh: str(o.zhCn) || en, en };
  };
  const id = str(r.id) || str(r.key);
  const name = localized(r.name);
  const description = localized(r.description);
  const source = PLUGIN_SOURCES.includes(r.source as PluginItem["source"])
    ? (r.source as PluginItem["source"])
    : "marketplace";
  const authKind = PLUGIN_AUTH_KINDS.includes(r.authKind as PluginItem["authKind"])
    ? (r.authKind as PluginItem["authKind"])
    : "none";
  const category = (PLUGIN_CATEGORY_IDS as readonly string[]).includes(str(r.category))
    ? (r.category as PluginCategoryId)
    : "custom";
  const connectionStatus = PLUGIN_CONNECTION_STATES.includes(
    r.connectionStatus as PluginConnectionState,
  )
    ? (r.connectionStatus as PluginConnectionState)
    : null;
  return {
    id,
    name: name.zh || id,
    nameEn: name.en || undefined,
    source,
    description: description.zh,
    descriptionEn: description.en || undefined,
    installed: r.installed === true,
    connected: r.connected === true || connectionStatus === "ready",
    authKind,
    enterpriseLocked: r.enterpriseLocked === true ? true : undefined,
    enterpriseManaged: r.enterpriseManaged === true ? true : undefined,
    sourceOrigin: typeof r.sourceOrigin === "string" && r.sourceOrigin.trim() ? r.sourceOrigin.trim() : undefined,
    credentialMode: typeof r.credentialMode === "string" && r.credentialMode.trim() ? r.credentialMode.trim() : undefined,
    revokedByPolicy: r.revokedByPolicy === true ? true : undefined,
    canUninstall: typeof r.canUninstall === "boolean" ? r.canUninstall : undefined,
    version: str(r.version),
    category,
    featured: r.featured === true,
    toolCount: num(r.toolCount),
    skillCount: num(r.skillCount),
    connectionCount: num(r.connectionCount),
    connectionStatus,
    usageTips: Array.isArray(r.usageTips)
      ? (r.usageTips as unknown[]).map((tip): PluginUsageTip => {
          const item = (tip ?? {}) as Record<string, unknown>;
          const title = localized(item.title);
          const prompt = localized(item.prompt);
          return {
            title: title.zh || title.en,
            titleEn: title.en || undefined,
            prompt: prompt.zh || prompt.en,
            promptEn: prompt.en || undefined,
          };
        })
      : undefined,
    personalModeOnly: r.personalModeOnly === true,
    author:
      typeof r.author === "string" && r.author.trim()
        ? r.author.trim()
        : r.author && typeof r.author === "object" && typeof (r.author as { name?: unknown }).name === "string"
          ? ((r.author as { name: string }).name.trim() || null)
          : null,
    thirdParty:
      typeof r.thirdParty === "boolean"
        ? r.thirdParty
        : source !== "marketplace" || (typeof r.author === "string" && r.author.trim() !== "" && r.author.trim().toLowerCase() !== "botseat"),
    logoUrl: safeLogoUrl(r.logoUrl ?? r.iconDataUrl),
    hasStorage: r.hasStorage === true ? true : undefined,
    storageCapabilities:
      r.storageCapabilities && typeof r.storageCapabilities === "object"
        ? normalizeStorageCapabilities(r.storageCapabilities)
        : null,
  };
}

function normalizeStorageCapabilities(raw: unknown): StorageCapabilities {
  const r = asRecord(raw);
  const writable = r.writable === true || r.write === true;
  return {
    list: r.list !== false,
    read: r.read !== false,
    write: writable,
    mkdir: r.mkdir === true || writable,
    move: r.move === true || r.supportsMove === true,
    delete: r.delete === true || r.supportsDelete === true,
    search: r.search === true,
    thumbnails: r.thumbnails === true,
    multiRoot: r.multiRoot === true,
    scopedDirectoryGrant: r.scopedDirectoryGrant === true,
    exportableDocs: r.exportableDocs === true || r.exportFormats === true,
  };
}

function normalizeStorageEntry(raw: unknown, fallbackRootId: string): StorageListResult["entries"][number] {
  const r = asRecord(raw);
  const isDir = r.isDir === true || r.kind === "folder";
  const rawSize = r.byteSize ?? r.sizeBytes;
  return {
    id: String(r.id ?? ""),
    rootId: typeof r.rootId === "string" && r.rootId ? r.rootId : fallbackRootId,
    parentId: typeof r.parentId === "string" ? r.parentId : null,
    name: String(r.name ?? r.id ?? ""),
    path: typeof r.path === "string" ? r.path : null,
    isDir,
    mimeType: typeof r.mimeType === "string" ? r.mimeType : null,
    byteSize: typeof rawSize === "number" && Number.isFinite(rawSize) ? rawSize : null,
    modifiedAt: typeof r.modifiedAt === "string" ? r.modifiedAt : null,
    hasThumbnail: r.hasThumbnail === true,
    exportFormats: Array.isArray(r.exportFormats)
      ? (r.exportFormats as StorageListResult["entries"][number]["exportFormats"])
      : undefined,
  };
}

function normalizeStorageListResult(
  raw: Record<string, unknown>,
  fallbackRootId: string,
): StorageListResult {
  const rootId = typeof raw.rootId === "string" && raw.rootId ? raw.rootId : fallbackRootId;
  const entriesRaw = Array.isArray(raw.entries) ? raw.entries : [];
  return {
    rootId,
    parentId: typeof raw.parentId === "string" ? raw.parentId : null,
    entries: entriesRaw.map((e) => normalizeStorageEntry(e, rootId)),
    nextCursor: typeof raw.nextCursor === "string" ? raw.nextCursor : null,
  };
}

function extractLocalizedLabel(raw: unknown, fallback: string): string {
  if (typeof raw === "string" && raw.trim()) return raw;
  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    const o = raw as Record<string, unknown>;
    const zh = typeof o.zhCn === "string" && o.zhCn.trim() ? o.zhCn : "";
    const en = typeof o.en === "string" && o.en.trim() ? o.en : "";
    return zh || en || fallback;
  }
  return fallback;
}

export function normalizeComposerStorageConnection(raw: unknown): ComposerStorageConnection {
  const r = asRecord(raw);
  const pluginKey = String(r.pluginKey ?? "");
  const rawIcon = r.iconUrl ?? r.icon;
  return {
    connectionId: String(r.connectionId ?? ""),
    pluginKey,
    pluginName: extractLocalizedLabel(r.pluginName, pluginKey),
    accountLabel: String(r.accountLabel ?? ""),
    providerKind: (typeof r.providerKind === "string"
      ? r.providerKind
      : "nas") as ComposerStorageConnection["providerKind"],
    capabilities: normalizeStorageCapabilities(r.capabilities),
    icon: typeof rawIcon === "string" ? rawIcon : null,
  };
}

export function normalizeStorageBotAccess(
  raw: Record<string, unknown>,
  fallbackConnectionId: string,
): StorageBotAccessSnapshot {
  const grants = Array.isArray(raw.grants)
    ? (raw.grants as StorageBotAccessSnapshot["grants"])
    : raw.grant && typeof raw.grant === "object" && !Array.isArray(raw.grant)
      ? [raw.grant as StorageBotAccessSnapshot["grants"][number]]
      : [];
  return {
    connectionId:
      typeof raw.connectionId === "string" ? raw.connectionId : fallbackConnectionId,
    pluginKey: typeof raw.pluginKey === "string" ? raw.pluginKey : "",
    accountLabel: typeof raw.accountLabel === "string" ? raw.accountLabel : "",
    capabilities: normalizeStorageCapabilities(raw.capabilities),
    enterpriseLocked: raw.enterpriseLocked === true ? true : undefined,
    grants,
  };
}

const PLUGIN_CONNECTION_STATES: readonly PluginConnectionState[] = [
  "ready",
  "needs_auth",
  "error",
  "revoked",
  "disconnected",
];

function asRecord(raw: unknown): Record<string, unknown> {
  return raw && typeof raw === "object" && !Array.isArray(raw)
    ? (raw as Record<string, unknown>)
    : {};
}

export function normalizePluginConnectionState(raw: unknown): PluginConnectionState {
  return PLUGIN_CONNECTION_STATES.includes(raw as PluginConnectionState)
    ? (raw as PluginConnectionState)
    : "disconnected";
}

function normalizeSetupField(raw: unknown): PluginSetupField | null {
  const r = asRecord(raw);
  const name = typeof r.name === "string" ? r.name.trim() : "";
  if (!name) return null;
  return {
    name,
    label: typeof r.label === "string" && r.label.trim() ? r.label : null,
    required: r.required === true,
    secret: r.secret === true,
    default: r.default,
    environment: typeof r.environment === "string" ? r.environment : null,
    format: typeof r.format === "string" ? r.format : null,
    description: typeof r.description === "string" ? r.description : null,
    placeholder: typeof r.placeholder === "string" && r.placeholder ? r.placeholder : null,
    i18n: normalizeSetupFieldI18n(r.i18n),
  };
}

function normalizeSetupFieldI18n(raw: unknown): Record<string, PluginSetupFieldText> | undefined {
  const map = asRecord(raw);
  const out: Record<string, PluginSetupFieldText> = {};
  for (const [locale, value] of Object.entries(map)) {
    const v = asRecord(value);
    const text: PluginSetupFieldText = {};
    if (typeof v.label === "string" && v.label.trim()) text.label = v.label;
    if (typeof v.description === "string" && v.description.trim()) text.description = v.description;
    if (typeof v.placeholder === "string" && v.placeholder.trim()) text.placeholder = v.placeholder;
    out[locale] = text;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function normalizeInstructionsI18n(raw: unknown): Record<string, string> | undefined {
  const map = asRecord(raw);
  const out: Record<string, string> = {};
  for (const [locale, value] of Object.entries(map)) {
    if (typeof value === "string" && value.trim()) out[locale] = value;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

function normalizeConnectorSummary(raw: unknown): PluginConnectorSummary {
  const r = asRecord(raw);
  const transport =
    r.transport === "http" || r.transport === "stdio" || r.transport === "builtin"
      ? r.transport
      : "stdio";
  const auth = r.auth === "oauth" || r.auth === "token" || r.auth === "none" ? r.auth : "none";
  const setup = asRecord(r.setup);
  const setupFields = Array.isArray(setup.fields)
    ? setup.fields.map(normalizeSetupField).filter((f): f is PluginSetupField => f !== null)
    : [];
  const notifications = asRecord(r.notifications);
  const hasNotifications = Boolean(r.notifications && typeof r.notifications === "object");
  const storageRaw =
    r.storage && typeof r.storage === "object" ? (r.storage as Record<string, unknown>) : null;
  const storageCapsRaw =
    storageRaw?.capabilities && typeof storageRaw.capabilities === "object"
      ? normalizeStorageCapabilities(storageRaw.capabilities)
      : r.storageCapabilities && typeof r.storageCapabilities === "object"
        ? normalizeStorageCapabilities(r.storageCapabilities)
        : null;
  const hasStorage = Boolean(storageRaw || r.hasStorage === true);
  const oauthRaw =
    r.oauth && typeof r.oauth === "object" ? (r.oauth as Record<string, unknown>) : null;
  const oauth = oauthRaw
    ? {
        registration:
          oauthRaw.registration === "dynamic" || oauthRaw.registration === "manual"
            ? (oauthRaw.registration as "dynamic" | "manual")
            : undefined,
        clientType: typeof oauthRaw.clientType === "string" ? oauthRaw.clientType : undefined,
        tokenEndpointAuthMethod:
          typeof oauthRaw.tokenEndpointAuthMethod === "string"
            ? oauthRaw.tokenEndpointAuthMethod
            : undefined,
        supportsLoopbackRedirect:
          typeof oauthRaw.supportsLoopbackRedirect === "boolean"
            ? oauthRaw.supportsLoopbackRedirect
            : undefined,
        authorizationEndpoint:
          typeof oauthRaw.authorizationEndpoint === "string"
            ? oauthRaw.authorizationEndpoint
            : undefined,
        tokenEndpoint:
          typeof oauthRaw.tokenEndpoint === "string" ? oauthRaw.tokenEndpoint : undefined,
        scope: typeof oauthRaw.scope === "string" ? oauthRaw.scope : undefined,
      }
    : null;
  return {
    id: typeof r.id === "string" ? r.id : "",
    transport,
    auth,
    oauth,
    endpoint: typeof r.endpoint === "string" && r.endpoint ? r.endpoint : null,
    setupFields,
    setupInstructions: typeof setup.instructions === "string" ? setup.instructions : null,
    setupInstructionsI18n: normalizeInstructionsI18n(setup.instructionsI18n),
    hasDeviceLink: Boolean(
      (r.deviceLink && typeof r.deviceLink === "object") ||
        (r.device_link && typeof r.device_link === "object"),
    ),
    hasNotifications,
    notificationsSupportsPriority:
      hasNotifications &&
      (notifications.supportsPriority === true || notifications.supports_priority === true),
    hasMessaging: Boolean(r.messaging && typeof r.messaging === "object"),
    hasStorage,
    storageCapabilities: storageCapsRaw,
  };
}

function normalizeManifestSummary(raw: unknown, fallbackKey = ""): PluginManifestSummary {
  const r = asRecord(raw);
  const rawSetupFields = Array.isArray(r.setupFields)
    ? r.setupFields
    : Array.isArray(r.setup_fields)
      ? r.setup_fields
      : [];
  const rawConnectors = Array.isArray(r.connections)
    ? r.connections
    : Array.isArray(r.connectors)
      ? r.connectors
      : [];
  return {
    key: typeof r.key === "string" && r.key ? r.key : fallbackKey,
    version: typeof r.version === "string" ? r.version : "",
    setupFields: rawSetupFields
      .map(normalizeSetupField)
      .filter((f): f is PluginSetupField => f !== null),
    connectors: rawConnectors.map(normalizeConnectorSummary),
  };
}

export function normalizePluginDeviceLink(raw: unknown): PluginDeviceLinkState | null {
  if (!isPlainRecord(raw)) return null;
  const r = raw;
  const sessionId =
    typeof r.sessionId === "string"
      ? r.sessionId
      : typeof r.session_id === "string"
        ? r.session_id
        : "";
  if (!sessionId) return null;
  const rawQr = r.qrCodeDataUrl ?? r.qr_code_data_url;
  const qrCodeDataUrl =
    typeof rawQr === "string" && rawQr.startsWith("data:image/") ? rawQr : null;
  const rawPairingUrl = r.pairingUrl ?? r.pairing_url;
  const pairingUrl =
    typeof rawPairingUrl === "string" && /^https?:\/\//i.test(rawPairingUrl)
      ? rawPairingUrl
      : null;
  const rawExpires = r.expiresAt ?? r.sessionExpiresAt ?? r.session_expires_at ?? r.expires_at;
  const rawGen = r.challengeGeneration ?? r.challenge_generation;
  return {
    status: typeof r.status === "string" ? r.status : undefined,
    sessionId,
    challengeGeneration:
      typeof rawGen === "number" && Number.isFinite(rawGen) ? rawGen : undefined,
    qrCodeDataUrl,
    pairingUrl,
    expiresAt: typeof rawExpires === "string" && rawExpires ? rawExpires : null,
    instructions: typeof r.instructions === "string" && r.instructions ? r.instructions : null,
  };
}

function normalizeSecretsConfigured(raw: unknown): Record<string, boolean> {
  const out: Record<string, boolean> = {};
  const map = asRecord(raw);
  for (const [key, val] of Object.entries(map)) {
    if (typeof val === "boolean") {
      out[key] = val;
    } else if (val && typeof val === "object" && !Array.isArray(val)) {
      out[key] = (val as Record<string, unknown>).configured === true;
    }
  }
  return out;
}

export function normalizePluginConnection(raw: unknown, fallbackId = ""): PluginConnection {
  const r = asRecord(raw);
  const cfg = asRecord(r.config);
  const values = asRecord(r.values ?? cfg.values);
  const secretsConfigured = normalizeSecretsConfigured(r.secretsConfigured ?? r.secrets);
  const rawLastError = r.lastError ?? r.last_error;
  const rawInstructions = r.instructions ?? cfg.instructions;
  return {
    id: typeof r.id === "string" && r.id ? r.id : fallbackId,
    pluginKey:
      typeof r.pluginKey === "string"
        ? r.pluginKey
        : typeof r.plugin_key === "string"
          ? r.plugin_key
          : "",
    accountLabel:
      typeof r.accountLabel === "string"
        ? r.accountLabel
        : typeof r.account_label === "string"
          ? r.account_label
          : "",
    status: normalizePluginConnectionState(r.status),
    lastError: typeof rawLastError === "string" && rawLastError ? rawLastError : null,
    values,
    secretsConfigured,
    deviceLink: normalizePluginDeviceLink(
      r.deviceLink ?? r.deviceLinkState ?? r.device_link_state,
    ),
    instructions: typeof rawInstructions === "string" && rawInstructions ? rawInstructions : null,
    oauthCallbackMode:
      r.oauthCallbackMode === "auto" ||
      r.oauthCallbackMode === "desktop" ||
      r.oauthCallbackMode === "server" ||
      r.oauthCallbackMode === "manual"
        ? r.oauthCallbackMode
        : cfg.oauthCallbackMode === "auto" ||
            cfg.oauthCallbackMode === "desktop" ||
            cfg.oauthCallbackMode === "server" ||
            cfg.oauthCallbackMode === "manual"
          ? cfg.oauthCallbackMode
          : undefined,
    resolvedOAuthCallbackMode:
      r.resolvedOAuthCallbackMode === "desktop" ||
      r.resolvedOAuthCallbackMode === "server" ||
      r.resolvedOAuthCallbackMode === "manual"
        ? r.resolvedOAuthCallbackMode
        : undefined,
    oauthLoopbackPort:
      typeof r.oauthLoopbackPort === "number"
        ? r.oauthLoopbackPort
        : typeof cfg.oauthLoopbackPort === "number"
          ? cfg.oauthLoopbackPort
          : undefined,
    manualCallbackUrl: typeof r.manualCallbackUrl === "string" ? r.manualCallbackUrl : undefined,
    callbackUrl: typeof r.callbackUrl === "string" ? r.callbackUrl : null,
    supportsWorkWebhook:
      typeof r.supportsWorkWebhook === "boolean" ? r.supportsWorkWebhook : undefined,
    webhookPath: typeof r.webhookPath === "string" ? r.webhookPath : null,
    webhookUrl: typeof r.webhookUrl === "string" ? r.webhookUrl : null,
    webhookReceivedAt:
      typeof r.webhookReceivedAt === "string"
        ? r.webhookReceivedAt
        : typeof cfg.webhookReceivedAt === "string"
          ? cfg.webhookReceivedAt
          : null,
  };
}

export function normalizePluginConnectionConfiguration(
  raw: unknown,
  fallbackId = "",
): PluginConnectionConfiguration {
  const r = asRecord(raw);
  const rawId = r.connectionId ?? r.connection_id ?? r.id;
  return {
    connectionId: typeof rawId === "string" && rawId ? rawId : fallbackId,
    pluginKey:
      typeof r.pluginKey === "string"
        ? r.pluginKey
        : typeof r.plugin_key === "string"
          ? r.plugin_key
          : "",
    accountLabel:
      typeof r.accountLabel === "string"
        ? r.accountLabel
        : typeof r.account_label === "string"
          ? r.account_label
          : "",
    status: normalizePluginConnectionState(r.status),
    values: asRecord(r.values),
    secretsConfigured: normalizeSecretsConfigured(r.secretsConfigured ?? r.secrets),
    instructions: typeof r.instructions === "string" && r.instructions ? r.instructions : null,
    oauthCallbackMode:
      r.oauthCallbackMode === "auto" ||
      r.oauthCallbackMode === "desktop" ||
      r.oauthCallbackMode === "server" ||
      r.oauthCallbackMode === "manual"
        ? r.oauthCallbackMode
        : undefined,
    resolvedOAuthCallbackMode:
      r.resolvedOAuthCallbackMode === "desktop" ||
      r.resolvedOAuthCallbackMode === "server" ||
      r.resolvedOAuthCallbackMode === "manual"
        ? r.resolvedOAuthCallbackMode
        : undefined,
    oauthLoopbackPort:
      typeof r.oauthLoopbackPort === "number" ? r.oauthLoopbackPort : undefined,
    manualCallbackUrl: typeof r.manualCallbackUrl === "string" ? r.manualCallbackUrl : undefined,
    callbackUrl: typeof r.callbackUrl === "string" ? r.callbackUrl : null,
    supportsWorkWebhook:
      typeof r.supportsWorkWebhook === "boolean" ? r.supportsWorkWebhook : undefined,
    webhookPath: typeof r.webhookPath === "string" ? r.webhookPath : null,
    webhookUrl: typeof r.webhookUrl === "string" ? r.webhookUrl : null,
    webhookReceivedAt: typeof r.webhookReceivedAt === "string" ? r.webhookReceivedAt : null,
  };
}

export function normalizePluginConnectionStatus(raw: unknown): PluginConnectionStatusItem {
  const r = asRecord(raw);
  const rawLastError = r.lastError ?? r.last_error;
  return {
    id: typeof r.id === "string" ? r.id : "",
    pluginKey:
      typeof r.pluginKey === "string"
        ? r.pluginKey
        : typeof r.plugin_key === "string"
          ? r.plugin_key
          : "",
    accountLabel:
      typeof r.accountLabel === "string"
        ? r.accountLabel
        : typeof r.account_label === "string"
          ? r.account_label
          : "",
    status: normalizePluginConnectionState(r.status),
    lastError: typeof rawLastError === "string" && rawLastError ? rawLastError : null,
    deviceLink: normalizePluginDeviceLink(
      r.deviceLink ?? r.deviceLinkState ?? r.device_link_state,
    ),
    supportsWorkWebhook:
      typeof r.supportsWorkWebhook === "boolean" ? r.supportsWorkWebhook : undefined,
    webhookPath: typeof r.webhookPath === "string" ? r.webhookPath : null,
    webhookUrl: typeof r.webhookUrl === "string" ? r.webhookUrl : null,
    webhookReceivedAt: typeof r.webhookReceivedAt === "string" ? r.webhookReceivedAt : null,
  };
}

export function normalizePluginManagement(raw: unknown): PluginManagementSnapshot {
  const r = asRecord(raw);
  const installations: PluginInstallationRecord[] = Array.isArray(r.installations)
    ? r.installations.map((item) => {
        const rec = asRecord(item);
        const pluginKey =
          typeof rec.pluginKey === "string"
            ? rec.pluginKey
            : typeof rec.plugin_key === "string"
              ? rec.plugin_key
              : "";
        return {
          id: typeof rec.id === "string" ? rec.id : pluginKey,
          pluginKey,
          version: typeof rec.version === "string" ? rec.version : "",
          status: typeof rec.status === "string" ? rec.status : "installed",
          manifest: normalizeManifestSummary(rec.manifest, pluginKey),
        };
      })
    : [];
  const connections: PluginConnection[] = Array.isArray(r.connections)
    ? r.connections.map((item) => normalizePluginConnection(item))
    : [];
  const drafts = Array.isArray(r.drafts) ? r.drafts.map((d) => normalizePluginDraft(d)) : [];
  const sources = Array.isArray(r.sources) ? r.sources.map((x) => normalizePluginSource(x)) : [];
  return { installations, connections, drafts, sources };
}

const pickStr = (rec: Record<string, unknown>, ...keys: string[]): string | null => {
  for (const k of keys) {
    const v = rec[k];
    if (typeof v === "string") return v;
  }
  return null;
};

/** Accepts the server's snake_case `plugin_drafts` row (or camelCase) plus optional Spec 010.6 import envelope metadata. */
export function normalizePluginDraft(raw: unknown, envelope?: unknown): PluginDraftView {
  const r = asRecord(raw);
  const env = asRecord(envelope);
  const manifest = asRecord(r.manifest);
  const validation = r.validation_errors ?? r.validationErrors;
  const rawFormat = pickStr(env, "format") ?? pickStr(r, "format");
  const format =
    rawFormat === "botseat" || rawFormat === "cursor-plugin" || rawFormat === "agent-plugin"
      ? rawFormat
      : undefined;
  const pickStrList = (val: unknown): string[] | undefined =>
    Array.isArray(val) ? val.filter((v): v is string => typeof v === "string") : undefined;
  const warnings = pickStrList(env.warnings ?? r.warnings);
  const files = pickStrList(env.files ?? r.files);
  const changes = pickStrList(env.changes ?? r.changes);
  return {
    id: pickStr(r, "id") ?? "",
    pluginKey: pickStr(r, "plugin_key", "pluginKey") ?? (typeof manifest.key === "string" ? manifest.key : ""),
    sourceKind: pickStr(r, "source_kind", "sourceKind") ?? "import",
    manifest,
    archiveSha256: pickStr(r, "archive_sha256", "archiveSha256"),
    validationErrors: Array.isArray(validation) ? validation : [],
    status: pickStr(r, "status") ?? "draft",
    createdAt: pickStr(r, "created_at", "createdAt") ?? "",
    updatedAt: pickStr(r, "updated_at", "updatedAt") ?? "",
    ...(format ? { format } : {}),
    ...(warnings ? { warnings } : {}),
    ...(files ? { files } : {}),
    ...(changes ? { changes } : {}),
  };
}

/** Accepts the server's snake_case `plugin_sources` row (or camelCase). */
export function normalizePluginSource(raw: unknown): PluginSourceView {
  const r = asRecord(raw);
  return {
    id: pickStr(r, "id") ?? "",
    name: pickStr(r, "name") ?? "",
    kind: pickStr(r, "kind") ?? "catalog",
    url: pickStr(r, "url") ?? "",
    enabled: r.enabled !== false,
    lastSyncedAt: pickStr(r, "last_synced_at", "lastSyncedAt"),
    catalogCache: r.catalog_cache ?? r.catalogCache ?? [],
    createdAt: pickStr(r, "created_at", "createdAt") ?? "",
    updatedAt: pickStr(r, "updated_at", "updatedAt") ?? "",
  };
}

export function normalizePluginDeviceLinkPollResult(raw: unknown): PluginDeviceLinkPollResult {
  const r = asRecord(raw);
  const deviceLink = normalizePluginDeviceLink(r.deviceLink ?? r.device_link);
  const rawStatus = r.status ?? deviceLink?.status;
  const status: PluginDeviceLinkPollResult["status"] =
    rawStatus === "ready" ||
    rawStatus === "expired" ||
    rawStatus === "stale" ||
    rawStatus === "idle" ||
    rawStatus === "pending"
      ? rawStatus
      : deviceLink
        ? "pending"
        : "idle";
  return { status, deviceLink };
}

const VALID_NOTIFICATION_CATEGORIES: readonly PluginNotificationCategory[] = [
  "action",
  "result",
  "todo",
  "message",
];

export function normalizePluginMessagingBindingView(raw: unknown): PluginMessagingBindingView {
  const root = asRecord(raw);
  const rawBinding = isPlainRecord(root.binding) ? root.binding : null;
  const diagRaw = asRecord(root.diagnostics);

  let binding: PluginMessagingBinding | null = null;
  if (rawBinding) {
    const cfg = asRecord(rawBinding.config);
    const reminderTime =
      typeof cfg.reminderTime === "string" && cfg.reminderTime.trim()
        ? cfg.reminderTime.trim()
        : typeof cfg.reminder_time === "string" && cfg.reminder_time.trim()
          ? cfg.reminder_time.trim()
          : "20:00";
    const reminderEnabled =
      typeof cfg.reminderEnabled === "boolean"
        ? cfg.reminderEnabled
        : typeof cfg.reminder_enabled === "boolean"
          ? cfg.reminder_enabled
          : Boolean(
              (typeof cfg.reminderTime === "string" && cfg.reminderTime.trim()) ||
                (typeof cfg.reminder_time === "string" && cfg.reminder_time.trim()),
            );
    const timeZone =
      typeof cfg.timeZone === "string" && cfg.timeZone.trim()
        ? cfg.timeZone.trim()
        : typeof cfg.time_zone === "string" && cfg.time_zone.trim()
          ? cfg.time_zone.trim()
          : "UTC";
    const rwh =
      typeof rawBinding.replyWindowHours === "number"
        ? rawBinding.replyWindowHours
        : typeof rawBinding.reply_window_hours === "number"
          ? rawBinding.reply_window_hours
          : null;
    binding = {
      id: typeof rawBinding.id === "string" ? rawBinding.id : "",
      platform: typeof rawBinding.platform === "string" ? rawBinding.platform : "",
      connectionId:
        typeof rawBinding.connectionId === "string"
          ? rawBinding.connectionId
          : typeof rawBinding.connection_id === "string"
            ? rawBinding.connection_id
            : "",
      botId:
        typeof rawBinding.botId === "string"
          ? rawBinding.botId
          : typeof rawBinding.bot_id === "string"
            ? rawBinding.bot_id
            : "",
      enabled: rawBinding.enabled !== false,
      replyWindowHours: rwh,
      reminderEnabled,
      reminderTime,
      timeZone,
      updatedAt:
        typeof rawBinding.updatedAt === "string"
          ? rawBinding.updatedAt
          : typeof rawBinding.updated_at === "string"
            ? rawBinding.updated_at
            : null,
    };
  }

  const replyWindowHours =
    typeof root.replyWindowHours === "number"
      ? root.replyWindowHours
      : typeof root.reply_window_hours === "number"
        ? root.reply_window_hours
        : binding?.replyWindowHours ?? null;

  return {
    supported: root.supported !== false,
    platform:
      typeof root.platform === "string" && root.platform
        ? root.platform
        : binding?.platform || null,
    replyWindowHours,
    binding,
    diagnostics: {
      lastInboundAt:
        typeof diagRaw.lastInboundAt === "string" && diagRaw.lastInboundAt
          ? diagRaw.lastInboundAt
          : null,
      lastReminderAt:
        typeof diagRaw.lastReminderAt === "string" && diagRaw.lastReminderAt
          ? diagRaw.lastReminderAt
          : null,
      lastReminderOutcome:
        typeof diagRaw.lastReminderOutcome === "string" && diagRaw.lastReminderOutcome
          ? diagRaw.lastReminderOutcome
          : null,
      knownPeers: typeof diagRaw.knownPeers === "number" ? diagRaw.knownPeers : 0,
    },
  };
}

export function normalizePluginNotificationSubscription(
  raw: unknown,
): PluginNotificationSubscription {
  const r = asRecord(raw);
  const categories = Array.isArray(r.categories)
    ? r.categories.filter((c): c is PluginNotificationCategory =>
        VALID_NOTIFICATION_CATEGORIES.includes(c as PluginNotificationCategory),
      )
    : (["action", "result"] as PluginNotificationCategory[]);
  const rawLevel = r.messageLevel ?? r.message_level;
  const messageLevel: PluginNotificationMessageLevel =
    rawLevel === "all" ? "all" : "final_only";
  const rawLastSuccess = r.lastSuccessAt ?? r.last_success_at;
  const rawLastError = r.lastError ?? r.last_error;
  return {
    enabled: r.enabled === true,
    categories,
    messageLevel,
    lastSuccessAt: typeof rawLastSuccess === "string" && rawLastSuccess ? rawLastSuccess : null,
    lastError: typeof rawLastError === "string" && rawLastError ? rawLastError : null,
  };
}

/** Accept both the server's snake_case `SavedSkill` and camelCase payloads. */
function normalizePluginSkill(raw: unknown): PluginSkillSummary {
  const r = (raw ?? {}) as Record<string, unknown>;
  const opt = (v: unknown) => (typeof v === "string" && v ? v : null);
  return {
    id: String(r.id ?? ""),
    botId: opt(r.botId ?? r.bot_id),
    slug: typeof r.slug === "string" ? r.slug : "",
    name: typeof r.name === "string" ? r.name : "",
    description: opt(r.description),
    sourcePluginId: opt(r.sourcePluginId ?? r.source_plugin_id),
    body: typeof r.body === "string" ? r.body : undefined,
    updatedAt: opt(r.updatedAt ?? r.updated_at) ?? undefined,
  };
}

interface ServerLibraryEntryRaw {
  id: string;
  botId?: string | null;
  kind?: string;
  sourceKind?: string;
  origin?: string;
  title?: string;
  searchSnippet?: string | null;
  fileName?: string | null;
  mimeType?: string | null;
  byteSize?: number | null;
  assetSha256?: string | null;
  assetRef?: string | null;
  file?: { fileName?: string; mimeType?: string; byteSize?: number } | null;
  outputFileUrl?: string | null;
  canMaterialize?: boolean;
  outcomeId?: string | null;
  outcomeRevision?: number | null;
  outcomeStatus?: string | null;
  canRestore?: boolean;
  canDeletePermanently?: boolean;
  channelId?: string | null;
  channelMessageId?: string | null;
  channelAvailable?: boolean;
  bot?: {
    id: string;
    name: string;
    avatarColor?: string;
    icon?: string | null;
    avatarUrl?: string | null;
    hasAvatar?: boolean;
    updatedAt?: string;
  } | null;
  pinned?: boolean;
  pinnedAt?: string | null;
  lastOpenedAt?: string | null;
  systemTags?: string[];
  customTags?: string[];
  tags?: string[];
  linkedOutcomes?: Array<{
    id: string;
    title: string;
    kind: string;
    status: string;
    relation: string;
    removable: boolean;
  }>;
  noteChildSummary?: { outcomeCount: number; deliverableCount: number } | null;
  trashedAt?: string | null;
  trashPurgeAt?: string | null;
  archivedAt?: string | null;
  archivePurgeAt?: string | null;
  createdAt?: string;
  updatedAt?: string;
  noteContent?: string | null;
  syncToMemory?: boolean | null;
}

const VALID_SYSTEM_TAGS = new Set<string>(LIBRARY_SYSTEM_TAG_KEYS);

function normalizeServerLibraryEntryView(raw: ServerLibraryEntryRaw): LibraryEntryView {
  const kind: "note" | "file" = raw.kind === "note" ? "note" : "file";
  const origin: "user" | "bot" = raw.origin === "bot" ? "bot" : "user";
  const assetSha256 = raw.assetSha256 ?? (raw.assetRef?.startsWith("asset:") ? raw.assetRef.slice(6) : null);
  const assetRef = raw.assetRef ?? (assetSha256 ? `asset:${assetSha256}` : null);
  const byteSize =
    typeof raw.file?.byteSize === "number"
      ? raw.file.byteSize
      : typeof raw.byteSize === "number"
        ? raw.byteSize
        : 0;
  const fileName = raw.file?.fileName ?? raw.fileName ?? raw.title ?? raw.id;
  const mimeType = raw.file?.mimeType ?? raw.mimeType ?? "application/octet-stream";
  const systemTags = (raw.systemTags ?? []).filter((t): t is LibrarySystemTagKey =>
    VALID_SYSTEM_TAGS.has(t),
  );
  const tags = Array.isArray(raw.tags)
    ? raw.tags
    : Array.isArray(raw.customTags)
      ? raw.customTags
      : [];
  const linkedOutcomes = (raw.linkedOutcomes ?? []).map((l) => ({
    id: String(l.id),
    title: String(l.title ?? ""),
    kind: String(l.kind ?? "standard"),
    status: String(l.status ?? "active"),
    relation: (l.relation ?? "manual") as LibraryEntryView["linkedOutcomes"][number]["relation"],
    removable: Boolean(l.removable),
  }));
  const trashedAt = raw.trashedAt ?? null;
  const archivedAt = raw.archivedAt ?? null;
  return {
    id: String(raw.id ?? ""),
    kind,
    sourceKind: String(raw.sourceKind ?? "direct_upload"),
    origin,
    title: String(raw.title || raw.fileName || raw.id || ""),
    searchSnippet: String(raw.searchSnippet ?? ""),
    assetSha256,
    assetRef,
    file: kind === "file" ? { fileName, mimeType, byteSize } : null,
    outputFileUrl: raw.outputFileUrl ?? null,
    canMaterialize: Boolean(raw.canMaterialize),
    outcomeId: raw.outcomeId ?? null,
    outcomeRevision: typeof raw.outcomeRevision === "number" ? raw.outcomeRevision : null,
    outcomeStatus: raw.outcomeStatus ?? null,
    canRestore: typeof raw.canRestore === "boolean" ? raw.canRestore : Boolean(trashedAt && !archivedAt),
    canDeletePermanently:
      typeof raw.canDeletePermanently === "boolean"
        ? raw.canDeletePermanently
        : Boolean(trashedAt && !archivedAt),
    channelId: raw.channelId ?? null,
    channelMessageId: raw.channelMessageId ?? null,
    channelAvailable: Boolean(raw.channelAvailable && raw.channelId),
    botId: raw.botId ?? raw.bot?.id ?? null,
    bot: raw.bot
      ? {
          id: String(raw.bot.id),
          name: String(raw.bot.name ?? ""),
          avatarColor: String(raw.bot.avatarColor ?? ""),
          icon: raw.bot.icon ?? null,
          avatarUrl: raw.bot.avatarUrl ?? null,
          hasAvatar: Boolean(raw.bot.hasAvatar),
          updatedAt: String(raw.bot.updatedAt ?? ""),
        }
      : null,
    systemTags,
    tags,
    linkedOutcomes,
    noteChildSummary: raw.noteChildSummary ?? null,
    pinnedAt: raw.pinnedAt ?? (raw.pinned ? (raw.updatedAt ?? new Date().toISOString()) : null),
    lastOpenedAt: raw.lastOpenedAt ?? null,
    trashedAt,
    trashPurgeAt: raw.trashPurgeAt ?? null,
    archivedAt,
    archivePurgeAt: raw.archivePurgeAt ?? null,
    createdAt: raw.createdAt ?? raw.updatedAt ?? new Date().toISOString(),
    updatedAt: raw.updatedAt ?? new Date().toISOString(),
    noteContent: raw.noteContent !== undefined ? raw.noteContent : undefined,
    syncToMemory: raw.syncToMemory !== undefined ? raw.syncToMemory : undefined,
  };
}

function inferLibraryItemKind(raw: ServerLibraryEntryRaw): LibraryItem["kind"] {
  const tags = raw.systemTags ?? [];
  const mime = (raw.mimeType ?? "").toLowerCase();
  const name = (raw.fileName ?? raw.title ?? "").toLowerCase();
  if (mime.includes("pdf") || name.endsWith(".pdf")) return "pdf";
  if (
    tags.includes("sys:sheet") ||
    mime.includes("spreadsheet") ||
    mime.includes("csv") ||
    name.endsWith(".xlsx") ||
    name.endsWith(".xls") ||
    name.endsWith(".csv")
  ) {
    return "spreadsheet";
  }
  if (tags.includes("sys:image") || mime.startsWith("image/")) return "image";
  if (tags.includes("sys:site_code") || /\.(rs|ts|tsx|js|jsx|py|go|json|yaml|yml|sql|sh)$/.test(name)) {
    return "code";
  }
  return "doc";
}

function formatLibrarySourceLabel(
  sourceKind?: string,
  trashed?: boolean,
  archived?: boolean,
): string {
  if (trashed) return "回收站";
  if (archived) return "已归档";
  switch (sourceKind) {
    case "outcome_output":
      return "Outcome 产物";
    case "outcome_attachment":
      return "Outcome 附件";
    case "human_receipt":
      return "人工回执";
    case "chat_attachment":
      return "对话附件";
    case "forwarded_archive":
      return "归档转发";
    case "direct_upload":
      return "手动上传";
    case "outcome_note":
      return "笔记";
    default:
      return sourceKind || "资料";
  }
}

function normalizeServerLibraryEntry(raw: ServerLibraryEntryRaw): LibraryItem {
  const trashed = Boolean(raw.trashedAt);
  const archived = Boolean(raw.archivedAt) && !trashed;
  return {
    id: String(raw.id ?? ""),
    name: raw.fileName || raw.title || raw.id,
    kind: inferLibraryItemKind(raw),
    sizeLabel: raw.mimeType || raw.kind || "file",
    sourceLabel: formatLibrarySourceLabel(raw.sourceKind, trashed, archived),
    pinned: Boolean(raw.pinned),
    trashed,
    archived,
    updatedAt: raw.updatedAt ?? "",
    botId: raw.botId ?? null,
    assetSha256: raw.assetSha256 ?? null,
    mimeType: raw.mimeType ?? null,
    trashPurgeAt: raw.trashPurgeAt ?? null,
    archivePurgeAt: raw.archivePurgeAt ?? null,
  };
}

/** ASCII slug for a skill name; CJK-only names get a stable-enough generated slug. */
function skillSlugFor(name: string): string {
  const ascii = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return ascii || `skill-${Date.now().toString(36)}`;
}

/** Only image data URLs and http(s) URLs are rendered as plugin logos. */
function safeLogoUrl(v: unknown): string | null {
  return typeof v === "string" &&
    /^(?:https?:\/\/|data:image\/(?:png|jpeg|gif|webp|svg\+xml)(?:;base64)?,)/i.test(v)
    ? v
    : null;
}

function optText(value: unknown): string | undefined {
  return typeof value === "string" && value.length > 0 ? value : undefined;
}

function normalizeActivityLogTask(value: unknown): ActivityLogTask | null {
  if (!value || typeof value !== "object") return null;
  const r = value as Record<string, unknown>;
  const id = optText(r.id);
  if (!id) return null;
  const startedAt = optText(r.startedAt) ?? new Date().toISOString();
  return {
    id,
    botId: String(r.botId ?? ""),
    status: String(r.status ?? "completed"),
    title: String(r.title ?? ""),
    detail: String(r.detail ?? ""),
    origin: String(r.origin ?? ""),
    channelId: optText(r.channelId) ?? null,
    startedAt,
    updatedAt: optText(r.updatedAt) ?? startedAt,
  };
}

function normalizeActivityLogOp(value: unknown): ActivityLogOp | null {
  if (!value || typeof value !== "object") return null;
  const r = value as Record<string, unknown>;
  const id = optText(r.id);
  if (!id) return null;
  return {
    id,
    sequence: typeof r.sequence === "number" ? r.sequence : 0,
    kind: String(r.kind ?? "tool"),
    status: String(r.status ?? "completed"),
    title: String(r.title ?? ""),
    detail: String(r.detail ?? ""),
    toolName: optText(r.toolName),
    input: optText(r.input),
    inputTruncated: r.inputTruncated === true,
    command: optText(r.command),
    commandTruncated: r.commandTruncated === true,
    output: optText(r.output),
    outputTruncated: r.outputTruncated === true,
    repeatCount: typeof r.repeatCount === "number" ? r.repeatCount : undefined,
    createdAt: optText(r.createdAt) ?? new Date().toISOString(),
    endedAt: optText(r.endedAt),
  };
}
