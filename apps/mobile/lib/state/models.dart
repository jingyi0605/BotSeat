import 'package:flutter/foundation.dart';

import '../design_system/bot_avatar.dart';
import '../design_system/theme_tokens.dart';
import '../l10n/app_strings.dart';

/// In-memory domain models shared by all Stage 3 screens. They are plain
/// immutable values so live Rust Core / FFI sync (Step 5) can replace whole
/// lists through `AppController.apply*` without touching widgets.

enum ThemePreference { system, light, dark }

enum SpaceKind { personal, enterprise }

enum ConnectionMode {
  /// Rich local seed data, no backend (design previews, widget tests).
  preview,

  /// Wired to a real BotSeat server through the Rust Core FFI.
  liveBackend,
}

enum ConversationSection { work, life }

/// User-defined sidebar section from `GET /api/v0/settings/sidebar`.
@immutable
class SidebarSectionSpec {
  const SidebarSectionSpec({required this.id, required this.name, this.collapsed = false});

  final String id;
  final String name;
  final bool collapsed;
}

@immutable
class AppUser {
  const AppUser({
    required this.id,
    required this.displayName,
    required this.username,
    this.email,
    this.avatarUrl,
    this.addressName,
  });

  final String id;
  final String displayName;
  final String username;
  final String? email;

  /// Authenticated server path of the uploaded profile photo (cache-busted with `?v=`).
  final String? avatarUrl;

  /// How bots address the user; null falls back to the display name.
  final String? addressName;

  AppUser copyWith({
    String? displayName,
    String? email,
    String? avatarUrl,
    bool clearAvatarUrl = false,
    String? addressName,
    bool clearAddressName = false,
  }) =>
      AppUser(
        id: id,
        displayName: displayName ?? this.displayName,
        username: username,
        email: email ?? this.email,
        avatarUrl: clearAvatarUrl ? null : (avatarUrl ?? this.avatarUrl),
        addressName: clearAddressName ? null : (addressName ?? this.addressName),
      );

  String get initial => displayName.isEmpty ? '?' : String.fromCharCodes(<int>[displayName.runes.first]).toUpperCase();
}

@immutable
class SavedSpace {
  const SavedSpace({
    required this.id,
    required this.kind,
    required this.name,
    required this.serverUrl,
    this.enterpriseName,
  });

  final String id;
  final SpaceKind kind;
  final LocalizedText name;
  final String serverUrl;
  final String? enterpriseName;

  bool get isEnterprise => kind == SpaceKind.enterprise;
}

@immutable
class BotProfile {
  const BotProfile({
    required this.id,
    required this.name,
    required this.avatar,
    required this.description,
    this.roleTag,
    this.section = ConversationSection.work,
    this.pinned = false,
    this.working = false,
    this.model = 'Opus 5.5',
    this.memoryCount = 0,
    this.libraryCount = 0,
    this.privateToOwner = true,
    this.avatarUrl,
    this.dmChannelId,
    this.instructions = '',
    this.voice,
    this.notificationsEnabled = true,
    this.imageGenerationEnabled = true,
    this.isPrimary = false,
    this.targetComputerId,
    this.modelProviderId,
    this.modelId,
    this.modelReasoning,
    this.effectiveModelLabel,
    this.inferenceFallback = false,
    this.updatedAt,
  });

  final String id;
  final LocalizedText name;
  final BotAvatarSpec avatar;
  final LocalizedText description;

  /// Small tag next to the name in the directory ("调研", "研发") and bot title.
  final LocalizedText? roleTag;
  final ConversationSection section;
  final bool pinned;
  final bool working;
  final String model;
  final int memoryCount;
  final int libraryCount;
  final bool privateToOwner;
  final String? avatarUrl;
  final String? dmChannelId;
  final String instructions;
  final String? voice;
  final bool notificationsEnabled;
  final bool imageGenerationEnabled;
  final bool isPrimary;
  final String? targetComputerId;
  final String? modelProviderId;
  final String? modelId;
  final String? modelReasoning;
  final String? effectiveModelLabel;
  final bool inferenceFallback;
  final String? updatedAt;

  bool get hasDedicatedModel =>
      (modelProviderId != null && modelProviderId!.isNotEmpty) || (modelId != null && modelId!.isNotEmpty);

  BotProfile copyWith({
    bool? pinned,
    bool? working,
    LocalizedText? name,
    BotAvatarSpec? avatar,
    LocalizedText? description,
    LocalizedText? roleTag,
    bool clearRoleTag = false,
    String? model,
    String? avatarUrl,
    bool clearAvatarUrl = false,
    String? dmChannelId,
    String? instructions,
    String? voice,
    bool clearVoice = false,
    bool? notificationsEnabled,
    bool? imageGenerationEnabled,
    bool? isPrimary,
    String? targetComputerId,
    bool clearTargetComputerId = false,
    String? modelProviderId,
    String? modelId,
    String? modelReasoning,
    bool clearDedicatedModel = false,
    String? effectiveModelLabel,
    bool? inferenceFallback,
    String? updatedAt,
  }) {
    return BotProfile(
      id: id,
      name: name ?? this.name,
      avatar: avatar ?? this.avatar,
      description: description ?? this.description,
      roleTag: clearRoleTag ? null : (roleTag ?? this.roleTag),
      section: section,
      pinned: pinned ?? this.pinned,
      working: working ?? this.working,
      model: model ?? this.model,
      memoryCount: memoryCount,
      libraryCount: libraryCount,
      privateToOwner: privateToOwner,
      avatarUrl: clearAvatarUrl ? null : (avatarUrl ?? this.avatarUrl),
      dmChannelId: dmChannelId ?? this.dmChannelId,
      instructions: instructions ?? this.instructions,
      voice: clearVoice ? null : (voice ?? this.voice),
      notificationsEnabled: notificationsEnabled ?? this.notificationsEnabled,
      imageGenerationEnabled: imageGenerationEnabled ?? this.imageGenerationEnabled,
      isPrimary: isPrimary ?? this.isPrimary,
      targetComputerId: clearTargetComputerId ? null : (targetComputerId ?? this.targetComputerId),
      modelProviderId: clearDedicatedModel ? null : (modelProviderId ?? this.modelProviderId),
      modelId: clearDedicatedModel ? null : (modelId ?? this.modelId),
      modelReasoning: modelReasoning ?? this.modelReasoning,
      effectiveModelLabel: effectiveModelLabel ?? this.effectiveModelLabel,
      inferenceFallback: inferenceFallback ?? this.inferenceFallback,
      updatedAt: updatedAt ?? this.updatedAt,
    );
  }
}

@immutable
class ConversationSummary {
  const ConversationSummary({
    required this.id,
    required this.title,
    required this.botIds,
    required this.lastMessage,
    required this.timeLabel,
    this.section = ConversationSection.work,
    this.unread = 0,
    this.typing = false,
    this.muted = false,
    this.tag,
    this.subtitle,
    this.avatarUrl,
    this.sectionId,
    this.hiddenFromSidebar = false,
  });

  final String id;
  final LocalizedText title;
  final List<String> botIds;
  final LocalizedText lastMessage;
  final LocalizedText timeLabel;
  final ConversationSection section;
  final int unread;
  final bool typing;
  final bool muted;
  final LocalizedText? tag;

  /// e.g. "3 个机器人" for group chats.
  final LocalizedText? subtitle;
  final String? avatarUrl;

  /// Server-defined section ID from `GET /api/v0/settings/sidebar`.
  final String? sectionId;
  final bool hiddenFromSidebar;

  bool get isGroup => botIds.length > 1;

  ConversationSummary copyWith({
    int? unread,
    bool? muted,
    bool? typing,
    LocalizedText? lastMessage,
    LocalizedText? timeLabel,
    String? avatarUrl,
    String? sectionId,
    bool? hiddenFromSidebar,
  }) {
    return ConversationSummary(
      id: id,
      title: title,
      botIds: botIds,
      lastMessage: lastMessage ?? this.lastMessage,
      timeLabel: timeLabel ?? this.timeLabel,
      section: section,
      unread: unread ?? this.unread,
      typing: typing ?? this.typing,
      muted: muted ?? this.muted,
      tag: tag,
      subtitle: subtitle,
      avatarUrl: avatarUrl ?? this.avatarUrl,
      sectionId: sectionId ?? this.sectionId,
      hiddenFromSidebar: hiddenFromSidebar ?? this.hiddenFromSidebar,
    );
  }
}

enum ChatRole { user, assistant, tool, system }

enum ChatBlockKind { text, toolSummary, headline, metrics, barChart, attachment, question, timeDivider }

@immutable
class ChatMessage {
  const ChatMessage({
    required this.id,
    required this.conversationId,
    required this.role,
    required this.kind,
    this.text = const LocalizedText.same(''),
    this.data = const <String, Object?>{},
  });

  final String id;
  final String conversationId;
  final ChatRole role;
  final ChatBlockKind kind;
  final LocalizedText text;

  /// Kind-specific payload (metric list, chart bars, file info, options).
  final Map<String, Object?> data;
}

enum NeedsMeKind { approval, decision, acceptance, todo }

extension NeedsMeKindX on NeedsMeKind {
  StatusTone get tone {
    switch (this) {
      case NeedsMeKind.approval:
        return StatusTone.pendingApproval;
      case NeedsMeKind.decision:
        return StatusTone.pendingDecision;
      case NeedsMeKind.acceptance:
        return StatusTone.pendingAcceptance;
      case NeedsMeKind.todo:
        return StatusTone.todo;
    }
  }

  LocalizedText get label {
    switch (this) {
      case NeedsMeKind.approval:
        return const LocalizedText('待批准', 'Approve');
      case NeedsMeKind.decision:
        return const LocalizedText('待决策', 'Decide');
      case NeedsMeKind.acceptance:
        return const LocalizedText('待验收', 'Review');
      case NeedsMeKind.todo:
        return const LocalizedText('待办', 'To-do');
    }
  }
}

@immutable
class NeedsMeItem {
  const NeedsMeItem({
    required this.id,
    required this.kind,
    required this.title,
    required this.meta,
    this.botId,
    this.actionLabel,
    this.snoozeOptions = const <LocalizedText>[],
  });

  final String id;
  final NeedsMeKind kind;
  final LocalizedText title;
  final LocalizedText meta;
  final String? botId;
  final LocalizedText? actionLabel;
  final List<LocalizedText> snoozeOptions;
}

@immutable
class OutcomeSummary {
  const OutcomeSummary({
    required this.id,
    required this.title,
    required this.status,
    required this.stepsDone,
    required this.stepsTotal,
    required this.due,
    this.botId,
  });

  final String id;
  final LocalizedText title;
  final LocalizedText status;
  final int stepsDone;
  final int stepsTotal;
  final LocalizedText due;
  final String? botId;

  double get progress => stepsTotal == 0 ? 0 : stepsDone / stepsTotal;
}

@immutable
class OutcomeStats {
  const OutcomeStats({
    required this.needsMe,
    required this.inProgress,
    required this.dueThisWeek,
    required this.doneThisWeek,
    this.acceptedGoals = 0,
    this.allGoals = 0,
  });

  final int needsMe;
  final int inProgress;
  final int dueThisWeek;
  final int doneThisWeek;
  final int acceptedGoals;
  final int allGoals;
}

@immutable
class CalendarEvent {
  const CalendarEvent({
    required this.id,
    required this.date,
    required this.title,
    required this.kind,
    required this.meta,
    this.timeLabel,
    this.botId,
    this.overdue = false,
    this.outcomeId,
    this.workItemId,
  });

  final String id;
  final DateTime date;

  /// Null = all-day.
  final String? timeLabel;
  final LocalizedText title;
  final CalendarEventKind kind;
  final LocalizedText meta;
  final String? botId;
  final bool overdue;
  final String? outcomeId;
  final String? workItemId;

  bool get allDay => timeLabel == null;
}

enum LibraryKind { pdf, xlsx, image, pptx, note, video, docx, json }

extension LibraryKindX on LibraryKind {
  String get badge {
    switch (this) {
      case LibraryKind.pdf:
        return 'PDF';
      case LibraryKind.xlsx:
        return 'XLSX';
      case LibraryKind.image:
        return 'PNG';
      case LibraryKind.pptx:
        return 'PPTX';
      case LibraryKind.note:
        return 'NOTE';
      case LibraryKind.video:
        return 'MP4';
      case LibraryKind.docx:
        return 'DOCX';
      case LibraryKind.json:
        return 'JSON';
    }
  }
}

enum LibrarySourceKind { me, bot, note, other }

@immutable
class LibraryLinkedOutcome {
  const LibraryLinkedOutcome({
    required this.id,
    required this.title,
    required this.kind,
    required this.status,
    required this.relation,
    required this.removable,
  });

  final String id;
  final String title;
  final String kind;
  final String status;
  final String relation;
  final bool removable;
}

@immutable
class LibraryEntry {
  const LibraryEntry({
    required this.id,
    required this.title,
    required this.kind,
    required this.meta,
    this.botId,
    this.channelId,
    this.pinned = false,
    this.linkedGoals = 0,
    this.preview,
    this.previewAsset,
    this.documentAsset,
    this.fileExtension,
    this.sizeLabel,
    this.sourceKind = LibrarySourceKind.bot,
    this.archived = false,
    this.trashed = false,
    this.updatedAt,
    this.outcomeId,
    this.outcomeRevision,
    this.noteContent,
    this.syncToMemory = false,
    this.linkedOutcomes = const <LibraryLinkedOutcome>[],
  });

  final String id;
  final LocalizedText title;
  final LibraryKind kind;
  final LocalizedText meta;
  final String? botId;
  final String? channelId;
  final bool pinned;
  final int linkedGoals;

  /// Short text preview (notes, contracts, JSON samples).
  final LocalizedText? preview;

  /// Authenticated image, video, or UTF-8 file suitable for a small inline preview.
  final ({String cacheKey, String apiPath})? previewAsset;

  /// Full file fetched only when the document viewer opens.
  final ({String cacheKey, String apiPath})? documentAsset;
  final String? fileExtension;
  final String? sizeLabel;
  final LibrarySourceKind sourceKind;
  final bool archived;
  final bool trashed;
  final DateTime? updatedAt;
  final String? outcomeId;
  final int? outcomeRevision;
  final String? noteContent;
  final bool syncToMemory;
  final List<LibraryLinkedOutcome> linkedOutcomes;

  LibraryEntry copyWith({
    LocalizedText? title,
    LocalizedText? preview,
    bool? pinned,
    int? linkedGoals,
    bool? archived,
    bool? trashed,
    LibrarySourceKind? sourceKind,
    DateTime? updatedAt,
    String? outcomeId,
    int? outcomeRevision,
    String? noteContent,
    bool? syncToMemory,
    List<LibraryLinkedOutcome>? linkedOutcomes,
  }) =>
      LibraryEntry(
        id: id,
        title: title ?? this.title,
        kind: kind,
        meta: meta,
        botId: botId,
        channelId: channelId,
        pinned: pinned ?? this.pinned,
        linkedGoals: linkedGoals ?? this.linkedGoals,
        preview: preview ?? this.preview,
        previewAsset: previewAsset,
        documentAsset: documentAsset,
        fileExtension: fileExtension,
        sizeLabel: sizeLabel,
        sourceKind: sourceKind ?? this.sourceKind,
        archived: archived ?? this.archived,
        trashed: trashed ?? this.trashed,
        updatedAt: updatedAt ?? this.updatedAt,
        outcomeId: outcomeId ?? this.outcomeId,
        outcomeRevision: outcomeRevision ?? this.outcomeRevision,
        noteContent: noteContent ?? this.noteContent,
        syncToMemory: syncToMemory ?? this.syncToMemory,
        linkedOutcomes: linkedOutcomes ?? this.linkedOutcomes,
      );
}

enum PluginConnectionState { notInstalled, installed, connected, needsScan, expired }

@immutable
class PluginItem {
  const PluginItem({
    required this.id,
    required this.name,
    required this.description,
    required this.category,
    required this.state,
    this.iconKey = 'puzzle',
    this.accounts = 0,
    this.featured = false,
    this.toolsCount,
    this.publisher,
    this.thirdParty = false,
    this.author,
    this.source = 'marketplace',
    this.logoUrl,
    this.version,
    this.authKind,
  });

  final String id;
  final LocalizedText name;
  final LocalizedText description;
  final LocalizedText category;
  final PluginConnectionState state;

  /// `BotSeatIcons` / kit.js icon name.
  final String iconKey;
  final int accounts;
  final bool featured;
  final int? toolsCount;
  final LocalizedText? publisher;

  /// True when the plugin is a third-party / community / custom plugin rather than built-in BotSeat official.
  final bool thirdParty;
  final String? author;
  final String source;
  final String? logoUrl;
  final String? version;
  final String? authKind;

  bool get isThirdParty =>
      thirdParty ||
      source != 'marketplace' ||
      (author != null && author!.trim().isNotEmpty && author!.trim().toLowerCase() != 'botseat');

  PluginItem copyWith({
    PluginConnectionState? state,
    int? accounts,
    bool? thirdParty,
    String? author,
    String? source,
    String? logoUrl,
    String? version,
    String? authKind,
  }) =>
      PluginItem(
        id: id,
        name: name,
        description: description,
        category: category,
        state: state ?? this.state,
        iconKey: iconKey,
        accounts: accounts ?? this.accounts,
        featured: featured,
        toolsCount: toolsCount,
        publisher: publisher,
        thirdParty: thirdParty ?? this.thirdParty,
        author: author ?? this.author,
        source: source ?? this.source,
        logoUrl: logoUrl ?? this.logoUrl,
        version: version ?? this.version,
        authKind: authKind ?? this.authKind,
      );
}

@immutable
class OnlineMarketplaceField {
  const OnlineMarketplaceField({
    required this.key,
    required this.label,
    this.description,
    this.target = 'env',
    this.headerName,
    this.valueTemplate,
    this.requiredField = false,
    this.secret = false,
    this.defaultValue,
  });

  final String key;
  final String label;
  final String? description;
  final String target;
  final String? headerName;
  final String? valueTemplate;
  final bool requiredField;
  final bool secret;
  final String? defaultValue;

  Map<String, dynamic> toJson() => <String, dynamic>{
        'key': key,
        'label': label,
        if (description != null) 'description': description,
        'target': target,
        if (headerName != null) 'headerName': headerName,
        if (valueTemplate != null) 'valueTemplate': valueTemplate,
        'required': requiredField,
        'secret': secret,
        if (defaultValue != null) 'defaultValue': defaultValue,
      };
}

@immutable
class OnlineMarketplaceApp {
  const OnlineMarketplaceApp({
    required this.id,
    required this.source,
    required this.title,
    this.titleZh,
    required this.description,
    this.descriptionZh,
    this.version = '',
    this.iconUrl,
    this.websiteUrl,
    this.repositoryUrl,
    required this.installKind,
    this.endpointUrl,
    this.packageCommand,
    this.packageArgs = const <String>[],
    this.packageUrl,
    this.requiresLocalConfirm = false,
    this.appSlug,
    this.fields = const <OnlineMarketplaceField>[],
    this.installed = false,
    this.needsDetail = false,
    this.rawJson,
  });

  final String id;

  /// `mcp_registry` | `modelscope` | `github_community` | `pipedream` | `composio`
  final String source;
  final String title;
  final String? titleZh;
  final String description;
  final String? descriptionZh;
  final String version;
  final String? iconUrl;
  final String? websiteUrl;
  final String? repositoryUrl;

  /// `remote_free` | `remote_key` | `local_package` | `github_package` | `pipedream_oauth` | `composio_oauth` | `unsupported`
  final String installKind;
  final String? endpointUrl;
  final String? packageCommand;
  final List<String> packageArgs;
  final String? packageUrl;
  final bool requiresLocalConfirm;
  final String? appSlug;
  final List<OnlineMarketplaceField> fields;
  final bool installed;
  final bool needsDetail;
  final Map<String, dynamic>? rawJson;

  bool get isThirdParty => source == 'github_community';

  bool get needsLocalConfirmation =>
      installKind == 'local_package' || (installKind == 'github_package' && requiresLocalConfirm);

  OnlineMarketplaceApp copyWith({
    bool? installed,
    bool? needsDetail,
    String? installKind,
    List<OnlineMarketplaceField>? fields,
    String? packageUrl,
    bool? requiresLocalConfirm,
  }) =>
      OnlineMarketplaceApp(
        id: id,
        source: source,
        title: title,
        titleZh: titleZh,
        description: description,
        descriptionZh: descriptionZh,
        version: version,
        iconUrl: iconUrl,
        websiteUrl: websiteUrl,
        repositoryUrl: repositoryUrl,
        installKind: installKind ?? this.installKind,
        endpointUrl: endpointUrl,
        packageCommand: packageCommand,
        packageArgs: packageArgs,
        packageUrl: packageUrl ?? this.packageUrl,
        requiresLocalConfirm: requiresLocalConfirm ?? this.requiresLocalConfirm,
        appSlug: appSlug,
        fields: fields ?? this.fields,
        installed: installed ?? this.installed,
        needsDetail: needsDetail ?? this.needsDetail,
        rawJson: rawJson,
      );

  Map<String, dynamic> toInstallPayload() {
    if (rawJson != null) return Map<String, dynamic>.of(rawJson!);
    return <String, dynamic>{
      'id': id,
      'source': source,
      'title': title,
      if (titleZh != null) 'titleZh': titleZh,
      'description': description,
      if (descriptionZh != null) 'descriptionZh': descriptionZh,
      'version': version,
      if (iconUrl != null) 'iconUrl': iconUrl,
      if (websiteUrl != null) 'websiteUrl': websiteUrl,
      if (repositoryUrl != null) 'repositoryUrl': repositoryUrl,
      'installKind': installKind,
      if (endpointUrl != null) 'endpointUrl': endpointUrl,
      if (packageCommand != null) 'packageCommand': packageCommand,
      'packageArgs': packageArgs,
      if (packageUrl != null) 'packageUrl': packageUrl,
      'requiresLocalConfirm': requiresLocalConfirm,
      if (appSlug != null) 'appSlug': appSlug,
      'fields': <Map<String, dynamic>>[for (final f in fields) f.toJson()],
      'installed': installed,
      'needsDetail': needsDetail,
    };
  }
}

@immutable
class PluginSourceSummary {
  const PluginSourceSummary({
    required this.id,
    required this.name,
    required this.url,
    this.enabled = true,
    this.lastSyncedAt,
    this.pluginCount = 0,
  });

  final String id;
  final String name;
  final String url;
  final bool enabled;
  final String? lastSyncedAt;
  final int pluginCount;

  PluginSourceSummary copyWith({
    String? name,
    String? url,
    bool? enabled,
    String? lastSyncedAt,
    int? pluginCount,
  }) =>
      PluginSourceSummary(
        id: id,
        name: name ?? this.name,
        url: url ?? this.url,
        enabled: enabled ?? this.enabled,
        lastSyncedAt: lastSyncedAt ?? this.lastSyncedAt,
        pluginCount: pluginCount ?? this.pluginCount,
      );
}

@immutable
class RoutineWebhookDetail {
  const RoutineWebhookDetail({
    required this.webhookId,
    required this.routineId,
    required this.sourceKind,
    required this.callbackUrl,
    this.publicUrl,
    this.authorizationHeader,
    this.bearerToken,
    this.enabled = true,
    this.status = 'connected',
    this.lastTriggeredAt,
  });

  final String webhookId;
  final String routineId;
  final String sourceKind;
  final String callbackUrl;
  final String? publicUrl;
  final String? authorizationHeader;
  final String? bearerToken;
  final bool enabled;
  final String status;
  final String? lastTriggeredAt;
}

@immutable
class RoutineItem {
  const RoutineItem({
    required this.id,
    required this.botId,
    this.botName,
    required this.title,
    required this.schedule,
    this.scheduleKind = 'cron',
    this.cronExpression,
    this.intervalSeconds,
    this.triggerConfig,
    this.prompt = '',
    this.nextRun,
    this.enabled = true,
  });

  final String id;
  final String botId;
  final LocalizedText? botName;
  final LocalizedText title;
  final LocalizedText schedule;
  final String scheduleKind;
  final String? cronExpression;
  final int? intervalSeconds;
  final Map<String, dynamic>? triggerConfig;
  final String prompt;
  final LocalizedText? nextRun;
  final bool enabled;

  RoutineItem copyWith({
    String? botId,
    LocalizedText? botName,
    LocalizedText? title,
    LocalizedText? schedule,
    String? scheduleKind,
    String? cronExpression,
    int? intervalSeconds,
    Map<String, dynamic>? triggerConfig,
    String? prompt,
    LocalizedText? nextRun,
    bool? enabled,
  }) =>
      RoutineItem(
        id: id,
        botId: botId ?? this.botId,
        botName: botName ?? this.botName,
        title: title ?? this.title,
        schedule: schedule ?? this.schedule,
        scheduleKind: scheduleKind ?? this.scheduleKind,
        cronExpression: cronExpression ?? this.cronExpression,
        intervalSeconds: intervalSeconds ?? this.intervalSeconds,
        triggerConfig: triggerConfig ?? this.triggerConfig,
        prompt: prompt ?? this.prompt,
        nextRun: nextRun ?? this.nextRun,
        enabled: enabled ?? this.enabled,
      );
}

enum MemoryKind { preference, fact, rule }

@immutable
class BotMemory {
  const BotMemory({required this.id, required this.botId, required this.text, this.kind = MemoryKind.fact});

  final String id;
  final String botId;
  final LocalizedText text;
  final MemoryKind kind;
}

@immutable
class ActiveTask {
  const ActiveTask({
    required this.id,
    required this.botId,
    required this.title,
    required this.detail,
    this.step,
    this.totalSteps,
    this.queued = false,
    this.collaboration = false,
    this.origin,
    this.channelId,
    this.startedAt,
  });

  final String id;
  final String botId;
  final LocalizedText title;
  final LocalizedText detail;
  final int? step;
  final int? totalSteps;
  final bool queued;
  final bool collaboration;
  final String? origin;
  final String? channelId;
  final DateTime? startedAt;

  double? get progress {
    final current = step;
    final total = totalSteps;
    if (queued || current == null || total == null || total <= 0 || current < 0 || current > total) return null;
    return current / total;
  }
}

/// One run entry from `GET /api/v0/activity/panel/bots/{botId}` (`today` + `earlier`).
@immutable
class ActivityRunRecord {
  const ActivityRunRecord({
    required this.id,
    required this.botId,
    required this.status,
    required this.origin,
    required this.title,
    this.detail = '',
    required this.startedAt,
    required this.updatedAt,
    this.channelId,
    this.unresolved = false,
  });

  final String id;
  final String botId;

  /// `running`, `queued`, `completed`, `failed`, `cancelled`, `interrupted`.
  final String status;

  /// `user`, `group`, `greeting`, `a2a`, `routine`, `automation`, `curation`, `voice_digest_silent`, `subagent`, ...
  final String origin;
  final String title;
  final String detail;
  final DateTime startedAt;
  final DateTime updatedAt;
  final String? channelId;
  final bool unresolved;

  bool get isLive => status == 'running' || status == 'queued';
}

/// One step / operation inside `GET /api/v0/activity/panel/tasks/{taskId}`.
@immutable
class ActivityRunOp {
  const ActivityRunOp({
    required this.id,
    required this.sequence,
    required this.kind,
    required this.status,
    required this.title,
    this.detail = '',
    required this.createdAt,
    this.endedAt,
    this.toolName,
    this.input,
    this.inputTruncated = false,
    this.command,
    this.commandTruncated = false,
    this.output,
    this.outputTruncated = false,
    this.repeatCount,
  });

  final String id;
  final int sequence;
  final String kind;
  final String status;
  final String title;
  final String detail;
  final DateTime createdAt;
  final DateTime? endedAt;
  final String? toolName;
  final String? input;
  final bool inputTruncated;
  final String? command;
  final bool commandTruncated;
  final String? output;
  final bool outputTruncated;
  final int? repeatCount;

  bool get isFailed => status == 'failed' || kind == 'error';
  bool get isLive => status == 'running' || status == 'queued';
}

/// Full run detail returned by `GET /api/v0/activity/panel/tasks/{taskId}`.
@immutable
class ActivityRunDetail {
  const ActivityRunDetail({
    this.task,
    required this.ops,
    this.truncated = false,
  });

  final ActivityRunRecord? task;
  final List<ActivityRunOp> ops;
  final bool truncated;
}

/// Identity revision record from `GET /api/v0/bots/{id}/identity/revisions`.
@immutable
class BotIdentityRevisionItem {
  const BotIdentityRevisionItem({
    required this.id,
    required this.botId,
    required this.source,
    required this.content,
    required this.charCount,
    required this.createdAt,
    this.restoredFromId,
  });

  final String id;
  final String botId;
  final String source;
  final String content;
  final int charCount;
  final DateTime createdAt;
  final String? restoredFromId;
}

/// Cloud computer / execution environment summary for bot computer binding.
@immutable
class CloudComputerInfo {
  const CloudComputerInfo({
    required this.id,
    required this.name,
    this.isDefault = false,
    this.lifecycleState = 'ready',
    this.status = 'ready',
    this.notes,
  });

  final String id;
  final String name;
  final bool isDefault;
  final String lifecycleState;
  final String status;
  final String? notes;

  bool get isOnline => lifecycleState == 'ready' && status == 'ready';
}

/// Connected provider & model catalog item for dedicated bot model picker.
@immutable
class BotModelCatalogEntry {
  const BotModelCatalogEntry({
    required this.providerId,
    required this.providerName,
    required this.modelId,
    required this.modelName,
    this.reasoningLevels = const <String>[],
    this.providerIcon,
  });

  final String providerId;
  final String providerName;
  final String modelId;
  final String modelName;
  final List<String> reasoningLevels;
  final String? providerIcon;
}

@immutable
class ModelProviderSummary {
  const ModelProviderSummary({
    required this.id,
    required this.name,
    required this.detail,
    this.warning = false,
    this.local = false,
    this.icon,
    this.presetId,
    this.apiFormat,
  });

  final String id;
  final String name;
  final LocalizedText detail;
  final bool warning;
  final bool local;
  final String? icon;
  final String? presetId;
  final String? apiFormat;
}

/// Time windows supported by `GET /api/v0/workspace/token-usage/details`.
enum PersonalUsagePeriod { today, last7d, last30d, currentMonth, all }

extension PersonalUsagePeriodX on PersonalUsagePeriod {
  String get apiValue => switch (this) {
        PersonalUsagePeriod.today => 'today',
        PersonalUsagePeriod.last7d => '7d',
        PersonalUsagePeriod.last30d => '30d',
        PersonalUsagePeriod.currentMonth => 'current_month',
        PersonalUsagePeriod.all => 'all',
      };

  static PersonalUsagePeriod parse(String? raw, {PersonalUsagePeriod fallback = PersonalUsagePeriod.currentMonth}) =>
      switch (raw?.trim().toLowerCase()) {
        'today' => PersonalUsagePeriod.today,
        '7d' => PersonalUsagePeriod.last7d,
        '30d' => PersonalUsagePeriod.last30d,
        'current_month' => PersonalUsagePeriod.currentMonth,
        'all' => PersonalUsagePeriod.all,
        _ => fallback,
      };
}

enum PersonalUsageGranularity { hour, day, month }

extension PersonalUsageGranularityX on PersonalUsageGranularity {
  static PersonalUsageGranularity? tryParse(String? raw) => switch (raw?.trim().toLowerCase()) {
        'hour' => PersonalUsageGranularity.hour,
        'day' => PersonalUsageGranularity.day,
        'month' => PersonalUsageGranularity.month,
        _ => null,
      };
}

@immutable
class PersonalUsageSummaryData {
  const PersonalUsageSummaryData({
    this.status,
    this.totalTokens,
    this.inputTokens,
    this.cacheReadTokens,
    this.cacheWriteTokens,
    this.cachedInputTokens,
    this.outputTokens,
    this.reasoningTokens,
    this.invocationCount = 0,
    this.knownInvocationCount,
    this.unknownInvocationCount = 0,
  });

  final String? status;
  final int? totalTokens;
  final int? inputTokens;
  final int? cacheReadTokens;
  final int? cacheWriteTokens;
  final int? cachedInputTokens;
  final int? outputTokens;
  final int? reasoningTokens;
  final int invocationCount;
  final int? knownInvocationCount;
  final int unknownInvocationCount;

  int? get effectiveCacheReadTokens => cacheReadTokens ?? cachedInputTokens;

  factory PersonalUsageSummaryData.fromJson(Map<dynamic, dynamic> json) {
    return PersonalUsageSummaryData(
      status: json['status']?.toString(),
      totalTokens: _optInt(json['totalTokens']),
      inputTokens: _optInt(json['inputTokens']),
      cacheReadTokens: _optInt(json['cacheReadTokens']),
      cacheWriteTokens: _optInt(json['cacheWriteTokens']),
      cachedInputTokens: _optInt(json['cachedInputTokens']),
      outputTokens: _optInt(json['outputTokens']),
      reasoningTokens: _optInt(json['reasoningTokens']),
      invocationCount: _optInt(json['invocationCount']) ?? 0,
      knownInvocationCount: _optInt(json['knownInvocationCount']),
      unknownInvocationCount: _optInt(json['unknownInvocationCount']) ?? 0,
    );
  }
}

@immutable
class PersonalUsagePeriodBucket {
  const PersonalUsagePeriodBucket({
    required this.bucket,
    this.label,
    this.totalTokens,
    this.inputTokens,
    this.outputTokens,
    this.invocationCount = 0,
    this.knownInvocationCount,
    this.unknownInvocationCount = 0,
  });

  final String bucket;
  final String? label;
  final int? totalTokens;
  final int? inputTokens;
  final int? outputTokens;
  final int invocationCount;
  final int? knownInvocationCount;
  final int unknownInvocationCount;

  factory PersonalUsagePeriodBucket.fromJson(Map<dynamic, dynamic> json) {
    return PersonalUsagePeriodBucket(
      bucket: (json['bucket'] ?? json['bucketKey'] ?? '').toString(),
      label: json['label']?.toString(),
      totalTokens: _optInt(json['totalTokens']),
      inputTokens: _optInt(json['inputTokens']),
      outputTokens: _optInt(json['outputTokens']),
      invocationCount: _optInt(json['invocationCount']) ?? 0,
      knownInvocationCount: _optInt(json['knownInvocationCount']),
      unknownInvocationCount: _optInt(json['unknownInvocationCount']) ?? 0,
    );
  }
}

@immutable
class PersonalUsageModelRow {
  const PersonalUsageModelRow({
    this.providerId,
    this.providerName,
    this.modelId,
    this.modelName,
    this.totalTokens,
    this.inputTokens,
    this.outputTokens,
    this.invocationCount = 0,
    this.knownInvocationCount,
    this.unknownInvocationCount = 0,
  });

  final String? providerId;
  final String? providerName;
  final String? modelId;
  final String? modelName;
  final int? totalTokens;
  final int? inputTokens;
  final int? outputTokens;
  final int invocationCount;
  final int? knownInvocationCount;
  final int unknownInvocationCount;

  factory PersonalUsageModelRow.fromJson(Map<dynamic, dynamic> json) {
    return PersonalUsageModelRow(
      providerId: json['providerId']?.toString(),
      providerName: json['providerName']?.toString(),
      modelId: json['modelId']?.toString(),
      modelName: json['modelName']?.toString(),
      totalTokens: _optInt(json['totalTokens']),
      inputTokens: _optInt(json['inputTokens']),
      outputTokens: _optInt(json['outputTokens']),
      invocationCount: _optInt(json['invocationCount']) ?? 0,
      knownInvocationCount: _optInt(json['knownInvocationCount']),
      unknownInvocationCount: _optInt(json['unknownInvocationCount']) ?? 0,
    );
  }
}

@immutable
class PersonalUsageBotRow {
  const PersonalUsageBotRow({
    this.botId,
    this.botName,
    this.system = false,
    this.deleted = false,
    this.totalTokens,
    this.inputTokens,
    this.outputTokens,
    this.invocationCount = 0,
    this.knownInvocationCount,
    this.unknownInvocationCount = 0,
  });

  final String? botId;
  final String? botName;
  final bool system;
  final bool deleted;
  final int? totalTokens;
  final int? inputTokens;
  final int? outputTokens;
  final int invocationCount;
  final int? knownInvocationCount;
  final int unknownInvocationCount;

  factory PersonalUsageBotRow.fromJson(Map<dynamic, dynamic> json) {
    return PersonalUsageBotRow(
      botId: json['botId']?.toString(),
      botName: json['botName']?.toString(),
      system: json['system'] == true,
      deleted: json['deleted'] == true,
      totalTokens: _optInt(json['totalTokens']),
      inputTokens: _optInt(json['inputTokens']),
      outputTokens: _optInt(json['outputTokens']),
      invocationCount: _optInt(json['invocationCount']) ?? 0,
      knownInvocationCount: _optInt(json['knownInvocationCount']),
      unknownInvocationCount: _optInt(json['unknownInvocationCount']) ?? 0,
    );
  }
}

@immutable
class PersonalUsageTaskTypeRow {
  const PersonalUsageTaskTypeRow({
    required this.taskType,
    this.totalTokens,
    this.inputTokens,
    this.outputTokens,
    this.invocationCount = 0,
    this.knownInvocationCount,
    this.unknownInvocationCount = 0,
  });

  final String taskType;
  final int? totalTokens;
  final int? inputTokens;
  final int? outputTokens;
  final int invocationCount;
  final int? knownInvocationCount;
  final int unknownInvocationCount;

  factory PersonalUsageTaskTypeRow.fromJson(Map<dynamic, dynamic> json) {
    return PersonalUsageTaskTypeRow(
      taskType: (json['taskType'] ?? 'other').toString(),
      totalTokens: _optInt(json['totalTokens']),
      inputTokens: _optInt(json['inputTokens']),
      outputTokens: _optInt(json['outputTokens']),
      invocationCount: _optInt(json['invocationCount']) ?? 0,
      knownInvocationCount: _optInt(json['knownInvocationCount']),
      unknownInvocationCount: _optInt(json['unknownInvocationCount']) ?? 0,
    );
  }
}

/// 4-dimensional personal token usage breakdown matching desktop `PersonalTokenUsageDetailsView`.
@immutable
class PersonalTokenUsageDetails {
  const PersonalTokenUsageDetails({
    required this.period,
    this.granularity,
    this.status,
    required this.summary,
    this.byPeriod = const <PersonalUsagePeriodBucket>[],
    this.byModel = const <PersonalUsageModelRow>[],
    this.byBot = const <PersonalUsageBotRow>[],
    this.byTaskType = const <PersonalUsageTaskTypeRow>[],
  });

  final PersonalUsagePeriod period;
  final PersonalUsageGranularity? granularity;
  final String? status;
  final PersonalUsageSummaryData summary;
  final List<PersonalUsagePeriodBucket> byPeriod;
  final List<PersonalUsageModelRow> byModel;
  final List<PersonalUsageBotRow> byBot;
  final List<PersonalUsageTaskTypeRow> byTaskType;

  String get resolvedStatus {
    final s = summary.status ?? status;
    if (s != null && s.isNotEmpty) return s;
    if (summary.invocationCount <= 0) return 'empty';
    if (summary.totalTokens == null) return 'unknown';
    return summary.unknownInvocationCount > 0 ? 'partial' : 'ready';
  }

  factory PersonalTokenUsageDetails.fromJson(
    Map<dynamic, dynamic> json, {
    PersonalUsagePeriod fallbackPeriod = PersonalUsagePeriod.currentMonth,
  }) {
    final summaryRaw = json['summary'];
    final summary =
        summaryRaw is Map ? PersonalUsageSummaryData.fromJson(summaryRaw) : const PersonalUsageSummaryData();
    return PersonalTokenUsageDetails(
      period: PersonalUsagePeriodX.parse(json['period']?.toString(), fallback: fallbackPeriod),
      granularity: PersonalUsageGranularityX.tryParse(json['granularity']?.toString()),
      status: json['status']?.toString(),
      summary: summary,
      byPeriod: <PersonalUsagePeriodBucket>[
        for (final item in (json['byPeriod'] as List? ?? const <dynamic>[]).whereType<Map>())
          PersonalUsagePeriodBucket.fromJson(item),
      ],
      byModel: <PersonalUsageModelRow>[
        for (final item in (json['byModel'] as List? ?? const <dynamic>[]).whereType<Map>())
          PersonalUsageModelRow.fromJson(item),
      ],
      byBot: <PersonalUsageBotRow>[
        for (final item in (json['byBot'] as List? ?? const <dynamic>[]).whereType<Map>())
          PersonalUsageBotRow.fromJson(item),
      ],
      byTaskType: <PersonalUsageTaskTypeRow>[
        for (final item in (json['byTaskType'] as List? ?? const <dynamic>[]).whereType<Map>())
          PersonalUsageTaskTypeRow.fromJson(item),
      ],
    );
  }
}

int? _optInt(Object? raw) => raw is num ? raw.toInt() : null;

/// Personal token usage (and enterprise read-only 8-field whitelist view).
/// Null fields render as "未知 / Unknown", never as 0.
@immutable
class TokenUsageSummary {
  const TokenUsageSummary({
    required this.monthTotal,
    required this.dailyTotals,
    this.today,
    this.thisWeek,
    this.lastMonth,
    this.status,
    this.inputTokens,
    this.outputTokens,
    this.invocationCount,
    this.knownInvocationCount,
    this.unknownInvocationCount,
    this.windowLabel,
    this.updatedAt,
    this.detailsByPeriod = const <PersonalUsagePeriod, PersonalTokenUsageDetails>{},
  });

  final int? monthTotal;
  final List<int> dailyTotals;
  final int? today;
  final int? thisWeek;
  final int? lastMonth;
  final String? status;
  final int? inputTokens;
  final int? outputTokens;
  final int? invocationCount;
  final int? knownInvocationCount;
  final int? unknownInvocationCount;
  final String? windowLabel;
  final String? updatedAt;
  final Map<PersonalUsagePeriod, PersonalTokenUsageDetails> detailsByPeriod;

  TokenUsageSummary copyWith({
    int? monthTotal,
    List<int>? dailyTotals,
    int? today,
    int? thisWeek,
    int? lastMonth,
    String? status,
    int? inputTokens,
    int? outputTokens,
    int? invocationCount,
    int? knownInvocationCount,
    int? unknownInvocationCount,
    String? windowLabel,
    String? updatedAt,
    Map<PersonalUsagePeriod, PersonalTokenUsageDetails>? detailsByPeriod,
  }) {
    return TokenUsageSummary(
      monthTotal: monthTotal ?? this.monthTotal,
      dailyTotals: dailyTotals ?? this.dailyTotals,
      today: today ?? this.today,
      thisWeek: thisWeek ?? this.thisWeek,
      lastMonth: lastMonth ?? this.lastMonth,
      status: status ?? this.status,
      inputTokens: inputTokens ?? this.inputTokens,
      outputTokens: outputTokens ?? this.outputTokens,
      invocationCount: invocationCount ?? this.invocationCount,
      knownInvocationCount: knownInvocationCount ?? this.knownInvocationCount,
      unknownInvocationCount: unknownInvocationCount ?? this.unknownInvocationCount,
      windowLabel: windowLabel ?? this.windowLabel,
      updatedAt: updatedAt ?? this.updatedAt,
      detailsByPeriod: detailsByPeriod ?? this.detailsByPeriod,
    );
  }
}

@immutable
class AppSettingsValues {
  const AppSettingsValues({
    this.timeZoneId = 'Asia/Shanghai',
    this.timeZoneLabel = const LocalizedText('上海', 'Shanghai'),
    this.defaultProviderId,
    this.defaultModel = 'Claude Sonnet 5.5',
    this.defaultReasoning = 'medium',
    this.quickModel = 'Claude Haiku 5.5',
    this.imageGenerationEnabled = true,
    this.imageGenerationModelLabel,
    this.realtimeVoiceEnabled = false,
    this.realtimeVoiceLabel,
    this.webSearchProviders = 3,
    this.tokenThisMonthLabel = '4.2M',
    this.serverVersion = '0.1.0-beta.2',
    this.serverUpdateVersion,
    this.serverUpdating = false,
    this.updateChannel = 'stable',
    this.appVersion = '0.1.0-beta.2 (68)',
    this.botNotifications = true,
    this.botMessageNotifyLevel = 'every_message',
    this.streamReplies = true,
    this.networkSharing = true,
    this.outboxPending = 2,
    this.installedPlugins = 12,
  });

  /// Clean empty settings used on fresh install / live backend before server sync.
  const AppSettingsValues.empty()
      : timeZoneId = '',
        timeZoneLabel = const LocalizedText('未设置', 'Not set'),
        defaultProviderId = null,
        defaultModel = '—',
        defaultReasoning = 'medium',
        quickModel = '',
        imageGenerationEnabled = false,
        imageGenerationModelLabel = null,
        realtimeVoiceEnabled = false,
        realtimeVoiceLabel = null,
        webSearchProviders = 0,
        tokenThisMonthLabel = '—',
        serverVersion = '—',
        serverUpdateVersion = null,
        serverUpdating = false,
        updateChannel = 'stable',
        appVersion = '0.1.0-beta.2 (68)',
        botNotifications = true,
        botMessageNotifyLevel = 'every_message',
        streamReplies = true,
        networkSharing = false,
        outboxPending = 0,
        installedPlugins = 0;

  final String timeZoneId;
  final LocalizedText timeZoneLabel;
  final String? defaultProviderId;
  final String defaultModel;
  final String defaultReasoning;
  final String quickModel;
  final bool imageGenerationEnabled;
  final String? imageGenerationModelLabel;
  final bool realtimeVoiceEnabled;
  final String? realtimeVoiceLabel;
  final int webSearchProviders;
  final String tokenThisMonthLabel;
  final String serverVersion;
  final String? serverUpdateVersion;

  /// True while the connected server reports an update in progress.
  final bool serverUpdating;
  final String updateChannel;
  final String appVersion;
  final bool botNotifications;
  final String botMessageNotifyLevel;
  final bool streamReplies;
  final bool networkSharing;
  final int outboxPending;
  final int installedPlugins;

  AppSettingsValues copyWith({
    String? timeZoneId,
    LocalizedText? timeZoneLabel,
    String? defaultProviderId,
    String? defaultModel,
    String? defaultReasoning,
    String? quickModel,
    bool? imageGenerationEnabled,
    String? imageGenerationModelLabel,
    bool clearImageGenerationModelLabel = false,
    bool? realtimeVoiceEnabled,
    String? realtimeVoiceLabel,
    int? webSearchProviders,
    String? tokenThisMonthLabel,
    String? appVersion,
    String? serverVersion,
    String? serverUpdateVersion,
    bool? serverUpdating,
    String? updateChannel,
    bool clearServerUpdateVersion = false,
    bool? botNotifications,
    String? botMessageNotifyLevel,
    bool? streamReplies,
    bool? networkSharing,
    int? outboxPending,
    int? installedPlugins,
  }) {
    return AppSettingsValues(
      timeZoneId: timeZoneId ?? this.timeZoneId,
      timeZoneLabel: timeZoneLabel ?? this.timeZoneLabel,
      defaultProviderId: defaultProviderId ?? this.defaultProviderId,
      defaultModel: defaultModel ?? this.defaultModel,
      defaultReasoning: defaultReasoning ?? this.defaultReasoning,
      quickModel: quickModel ?? this.quickModel,
      imageGenerationEnabled: imageGenerationEnabled ?? this.imageGenerationEnabled,
      imageGenerationModelLabel:
          clearImageGenerationModelLabel ? null : (imageGenerationModelLabel ?? this.imageGenerationModelLabel),
      realtimeVoiceEnabled: realtimeVoiceEnabled ?? this.realtimeVoiceEnabled,
      realtimeVoiceLabel: realtimeVoiceLabel ?? this.realtimeVoiceLabel,
      webSearchProviders: webSearchProviders ?? this.webSearchProviders,
      tokenThisMonthLabel: tokenThisMonthLabel ?? this.tokenThisMonthLabel,
      serverVersion: serverVersion ?? this.serverVersion,
      serverUpdateVersion: clearServerUpdateVersion ? null : (serverUpdateVersion ?? this.serverUpdateVersion),
      serverUpdating: serverUpdating ?? this.serverUpdating,
      updateChannel: updateChannel ?? this.updateChannel,
      appVersion: appVersion ?? this.appVersion,
      botNotifications: botNotifications ?? this.botNotifications,
      botMessageNotifyLevel: botMessageNotifyLevel ?? this.botMessageNotifyLevel,
      streamReplies: streamReplies ?? this.streamReplies,
      networkSharing: networkSharing ?? this.networkSharing,
      outboxPending: outboxPending ?? this.outboxPending,
      installedPlugins: installedPlugins ?? this.installedPlugins,
    );
  }
}

// -----------------------------------------------------------------------------
// Parallel Tasks & Temporary Sessions (`Spec 023`)
// -----------------------------------------------------------------------------

/// Duration window during which finished parallel tasks remain visible in lists
/// before auto-hiding. Active (`queued` / `running` / `waiting_approval`) tasks
/// always remain visible.
const Duration kParallelTaskVisibleWindow = Duration(hours: 8);

/// Optional clock override for deterministic unit/widget tests of the 8-hour
/// parallel task visibility window. Leave `null` in production.
DateTime Function()? debugParallelTaskNowOverride;

DateTime _currentParallelTaskTime() => (debugParallelTaskNowOverride?.call() ?? DateTime.now()).toUtc();

/// Returns parallel tasks that should currently be displayed in task lists:
/// active tasks always stay visible, while finished tasks stay visible only
/// within [kParallelTaskVisibleWindow] (8 hours) of their completion/update time.
List<BotTaskSummary> filterVisibleParallelTasks(
  Iterable<BotTaskSummary> tasks, {
  DateTime? now,
}) {
  final current = (now ?? _currentParallelTaskTime()).toUtc();
  return tasks
      .where((task) => task.isVisibleInTaskList(now: current))
      .toList(growable: false);
}

/// Returns the earliest UTC instant at which a currently visible finished task
/// crosses the 8-hour cutoff and should auto-hide, or `null` if none applies.
DateTime? nextParallelTaskExpiry(
  Iterable<BotTaskSummary> tasks, {
  DateTime? now,
}) {
  final current = (now ?? _currentParallelTaskTime()).toUtc();
  DateTime? earliest;
  for (final task in tasks) {
    final expiresAt = task.listExpiresAt;
    if (expiresAt == null || !expiresAt.isAfter(current)) continue;
    if (earliest == null || expiresAt.isBefore(earliest)) {
      earliest = expiresAt;
    }
  }
  return earliest;
}

/// User-facing persistent parallel task (`GET /api/v0/bots/{botId}/tasks`).
@immutable
class BotTaskSummary {
  const BotTaskSummary({
    required this.id,
    required this.botId,
    this.ownerUserId = '',
    this.ownershipEpoch = 0,
    required this.originChannelId,
    this.originChannelName,
    this.originChannelKind,
    this.originMessageId,
    this.assignmentNo = 1,
    this.generation = 1,
    this.deliveryMode = 'panel',
    this.viewedGeneration = 0,
    this.hasUnreadResult = false,
    this.resultRef,
    this.activeSubagentId,
    this.latestRunId,
    required this.title,
    required this.status,
    this.workspaceSubdir = '',
    this.resultSummary,
    this.lastError,
    this.pendingApprovalId,
    this.pendingApprovalMessageId,
    required this.createdAt,
    required this.updatedAt,
    this.completedAt,
  });

  final String id;
  final String botId;
  final String ownerUserId;
  final int ownershipEpoch;
  final String originChannelId;
  final String? originChannelName;
  final String? originChannelKind;
  final String? originMessageId;
  final int assignmentNo;
  final int generation;

  /// `"panel"` or `"legacy"`.
  final String deliveryMode;
  final int viewedGeneration;
  final bool hasUnreadResult;
  final Map<String, dynamic>? resultRef;
  final String? activeSubagentId;
  final String? latestRunId;
  final String title;

  /// `"queued" | "running" | "waiting_approval" | "completed" | "failed" | "cancelled"`.
  final String status;
  final String workspaceSubdir;
  final String? resultSummary;
  final String? lastError;
  final String? pendingApprovalId;
  final String? pendingApprovalMessageId;
  final DateTime createdAt;
  final DateTime updatedAt;
  final DateTime? completedAt;

  bool get isQueued => status == 'queued';
  bool get isRunning => status == 'running';
  bool get isWaitingApproval => status == 'waiting_approval';
  bool get isCompleted => status == 'completed';
  bool get isFailed => status == 'failed';
  bool get isCancelled => status == 'cancelled';
  bool get isActive => isQueued || isRunning || isWaitingApproval;
  bool get isVisibleAboveComposer => isActive || hasUnreadResult;
  DateTime get listAnchorTime => (completedAt ?? updatedAt).toUtc();
  DateTime? get listExpiresAt => isActive ? null : listAnchorTime.add(kParallelTaskVisibleWindow);

  bool isVisibleInTaskList({DateTime? now}) {
    if (isActive) return true;
    final current = (now ?? _currentParallelTaskTime()).toUtc();
    return current.difference(listAnchorTime) < kParallelTaskVisibleWindow;
  }

  BotTaskSummary copyWith({
    String? originChannelName,
    String? originChannelKind,
    int? generation,
    String? deliveryMode,
    int? viewedGeneration,
    bool? hasUnreadResult,
    Map<String, dynamic>? resultRef,
    String? activeSubagentId,
    String? latestRunId,
    String? title,
    String? status,
    String? resultSummary,
    String? lastError,
    bool clearLastError = false,
    String? pendingApprovalId,
    bool clearPendingApproval = false,
    String? pendingApprovalMessageId,
    DateTime? updatedAt,
    DateTime? completedAt,
  }) {
    return BotTaskSummary(
      id: id,
      botId: botId,
      ownerUserId: ownerUserId,
      ownershipEpoch: ownershipEpoch,
      originChannelId: originChannelId,
      originChannelName: originChannelName ?? this.originChannelName,
      originChannelKind: originChannelKind ?? this.originChannelKind,
      originMessageId: originMessageId,
      assignmentNo: assignmentNo,
      generation: generation ?? this.generation,
      deliveryMode: deliveryMode ?? this.deliveryMode,
      viewedGeneration: viewedGeneration ?? this.viewedGeneration,
      hasUnreadResult: hasUnreadResult ?? this.hasUnreadResult,
      resultRef: resultRef ?? this.resultRef,
      activeSubagentId: activeSubagentId ?? this.activeSubagentId,
      latestRunId: latestRunId ?? this.latestRunId,
      title: title ?? this.title,
      status: status ?? this.status,
      workspaceSubdir: workspaceSubdir,
      resultSummary: resultSummary ?? this.resultSummary,
      lastError: clearLastError ? null : (lastError ?? this.lastError),
      pendingApprovalId: clearPendingApproval ? null : (pendingApprovalId ?? this.pendingApprovalId),
      pendingApprovalMessageId:
          clearPendingApproval ? null : (pendingApprovalMessageId ?? this.pendingApprovalMessageId),
      createdAt: createdAt,
      updatedAt: updatedAt ?? this.updatedAt,
      completedAt: completedAt ?? this.completedAt,
    );
  }

  factory BotTaskSummary.fromJson(Map<dynamic, dynamic> json) {
    final now = DateTime.now().toUtc();
    DateTime parseDt(Object? raw, DateTime fallback) {
      if (raw is String && raw.isNotEmpty) {
        return DateTime.tryParse(raw) ?? fallback;
      }
      return fallback;
    }

    DateTime? parseOptDt(Object? raw) => (raw is String && raw.isNotEmpty) ? DateTime.tryParse(raw) : null;
    String? optStr(Object? raw) {
      final s = raw?.toString().trim() ?? '';
      return s.isEmpty ? null : s;
    }

    final rawRef = json['resultRef'];
    return BotTaskSummary(
      id: (json['id'] ?? '').toString(),
      botId: (json['botId'] ?? '').toString(),
      ownerUserId: (json['ownerUserId'] ?? '').toString(),
      ownershipEpoch: _optInt(json['ownershipEpoch']) ?? 0,
      originChannelId: (json['originChannelId'] ?? '').toString(),
      originChannelName: optStr(json['originChannelName']),
      originChannelKind: optStr(json['originChannelKind']),
      originMessageId: optStr(json['originMessageId']),
      assignmentNo: _optInt(json['assignmentNo']) ?? 1,
      generation: _optInt(json['generation']) ?? 1,
      deliveryMode: optStr(json['deliveryMode']) ?? 'panel',
      viewedGeneration: _optInt(json['viewedGeneration']) ?? 0,
      hasUnreadResult: json['hasUnreadResult'] == true,
      resultRef: rawRef is Map ? Map<String, dynamic>.from(rawRef) : null,
      activeSubagentId: optStr(json['activeSubagentId']),
      latestRunId: optStr(json['latestRunId']),
      title: (json['title'] ?? '').toString(),
      status: optStr(json['status']) ?? 'queued',
      workspaceSubdir: (json['workspaceSubdir'] ?? '').toString(),
      resultSummary: optStr(json['resultSummary']),
      lastError: optStr(json['lastError']),
      pendingApprovalId: optStr(json['pendingApprovalId']),
      pendingApprovalMessageId: optStr(json['pendingApprovalMessageId']),
      createdAt: parseDt(json['createdAt'], now),
      updatedAt: parseDt(json['updatedAt'], now),
      completedAt: parseOptDt(json['completedAt']),
    );
  }
}

/// Directed instruction / milestone message on a parallel task (`subagent_messages`).
@immutable
class BotTaskMessage {
  const BotTaskMessage({
    required this.id,
    required this.subagentId,
    this.taskId,
    required this.senderKind,
    required this.clientId,
    required this.sequence,
    required this.content,
    this.consumedAt,
    required this.createdAt,
  });

  final String id;
  final String subagentId;
  final String? taskId;
  final String senderKind;
  final String clientId;
  final int sequence;
  final String content;
  final DateTime? consumedAt;
  final DateTime createdAt;

  bool get isConsumed => consumedAt != null;

  factory BotTaskMessage.fromJson(Map<dynamic, dynamic> json) {
    final now = DateTime.now().toUtc();
    DateTime? parseOptDt(Object? raw) => (raw is String && raw.isNotEmpty) ? DateTime.tryParse(raw) : null;
    final rawTaskId = json['taskId']?.toString().trim() ?? '';
    return BotTaskMessage(
      id: (json['id'] ?? '').toString(),
      subagentId: (json['subagentId'] ?? '').toString(),
      taskId: rawTaskId.isEmpty ? null : rawTaskId,
      senderKind: (json['senderKind'] ?? 'user_steer').toString(),
      clientId: (json['clientId'] ?? '').toString(),
      sequence: _optInt(json['sequence']) ?? 0,
      content: (json['content'] ?? '').toString(),
      consumedAt: parseOptDt(json['consumedAt']),
      createdAt: parseOptDt(json['createdAt']) ?? now,
    );
  }
}

/// Full parallel task detail (`GET /api/v0/bots/{botId}/tasks/{taskId}`).
@immutable
class BotTaskDetail {
  const BotTaskDetail({
    required this.summary,
    this.subagentType,
    this.subagentStatus,
    this.messages = const <BotTaskMessage>[],
  });

  final BotTaskSummary summary;
  final String? subagentType;
  final String? subagentStatus;
  final List<BotTaskMessage> messages;

  String get id => summary.id;
  String get botId => summary.botId;
  String get title => summary.title;
  String get status => summary.status;
  int get generation => summary.generation;

  BotTaskDetail copyWith({
    BotTaskSummary? summary,
    String? subagentType,
    String? subagentStatus,
    List<BotTaskMessage>? messages,
  }) =>
      BotTaskDetail(
        summary: summary ?? this.summary,
        subagentType: subagentType ?? this.subagentType,
        subagentStatus: subagentStatus ?? this.subagentStatus,
        messages: messages ?? this.messages,
      );

  factory BotTaskDetail.fromJson(Map<dynamic, dynamic> json) {
    final summary = BotTaskSummary.fromJson(json);
    String? optStr(Object? raw) {
      final s = raw?.toString().trim() ?? '';
      return s.isEmpty ? null : s;
    }

    final messages = <BotTaskMessage>[
      for (final item in (json['messages'] as List? ?? const <dynamic>[]).whereType<Map>())
        BotTaskMessage.fromJson(item),
    ];
    return BotTaskDetail(
      summary: summary,
      subagentType: optStr(json['subagentType']),
      subagentStatus: optStr(json['subagentStatus']),
      messages: messages,
    );
  }
}

@immutable
class BotTaskMessageDeliveryResult {
  const BotTaskMessageDeliveryResult({
    required this.task,
    this.message,
    required this.delivery,
    this.duplicate = false,
  });

  final BotTaskSummary task;
  final BotTaskMessage? message;

  /// `"queued" | "waiting_approval" | "resumed"`.
  final String delivery;
  final bool duplicate;
}

@immutable
class BotTaskStopResult {
  const BotTaskStopResult({
    required this.task,
    this.cancelTransportPending = false,
  });

  final BotTaskSummary task;
  final bool cancelTransportPending;
}

@immutable
class BotTaskShareResult {
  const BotTaskShareResult({
    this.message,
    this.duplicate = false,
  });

  final Map<String, dynamic>? message;
  final bool duplicate;
}

/// Temporary session summary (`GET /api/v0/bots/{botId}/side-chats`).
@immutable
class SideChatSummary {
  const SideChatSummary({
    required this.channelId,
    required this.botId,
    required this.name,
    this.isOpen = true,
    this.unreadCount = 0,
    this.lastMessagePreview,
    this.activeTaskCount = 0,
    required this.createdAt,
    required this.updatedAt,
  });

  final String channelId;
  final String botId;
  final String name;
  final bool isOpen;
  final int unreadCount;
  final String? lastMessagePreview;
  final int activeTaskCount;
  final DateTime createdAt;
  final DateTime updatedAt;

  SideChatSummary copyWith({
    String? name,
    bool? isOpen,
    int? unreadCount,
    String? lastMessagePreview,
    bool clearLastMessagePreview = false,
    int? activeTaskCount,
    DateTime? updatedAt,
  }) =>
      SideChatSummary(
        channelId: channelId,
        botId: botId,
        name: name ?? this.name,
        isOpen: isOpen ?? this.isOpen,
        unreadCount: unreadCount ?? this.unreadCount,
        lastMessagePreview: clearLastMessagePreview ? null : (lastMessagePreview ?? this.lastMessagePreview),
        activeTaskCount: activeTaskCount ?? this.activeTaskCount,
        createdAt: createdAt,
        updatedAt: updatedAt ?? this.updatedAt,
      );

  factory SideChatSummary.fromJson(Map<dynamic, dynamic> json) {
    final now = DateTime.now().toUtc();
    DateTime parseDt(Object? raw) => (raw is String && raw.isNotEmpty) ? (DateTime.tryParse(raw) ?? now) : now;
    final preview = json['lastMessagePreview']?.toString().trim() ?? '';
    return SideChatSummary(
      channelId: (json['channelId'] ?? json['id'] ?? '').toString(),
      botId: (json['botId'] ?? '').toString(),
      name: (json['name'] ?? '').toString(),
      isOpen: json['isOpen'] != false,
      unreadCount: _optInt(json['unreadCount']) ?? 0,
      lastMessagePreview: preview.isEmpty ? null : preview,
      activeTaskCount: _optInt(json['activeTaskCount']) ?? 0,
      createdAt: parseDt(json['createdAt']),
      updatedAt: parseDt(json['updatedAt']),
    );
  }
}

@immutable
class SideChatDeleteResult {
  const SideChatDeleteResult({
    this.ok = true,
    this.deleted = true,
    this.deleting = false,
    required this.channelId,
    this.cancelTransportPending = false,
  });

  final bool ok;
  final bool deleted;
  final bool deleting;
  final String channelId;
  final bool cancelTransportPending;
}
