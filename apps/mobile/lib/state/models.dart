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
  const AppUser({required this.id, required this.displayName, required this.username});

  final String id;
  final String displayName;
  final String username;

  String get initial => displayName.isEmpty ? '?' : String.fromCharCode(displayName.runes.first).toUpperCase();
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
  });

  final String id;
  final LocalizedText name;
  final BotAvatarSpec avatar;
  final LocalizedText description;

  /// Small tag next to the name in the directory ("调研", "研发").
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

  BotProfile copyWith({
    bool? pinned,
    bool? working,
    LocalizedText? name,
    BotAvatarSpec? avatar,
    LocalizedText? description,
    String? model,
    String? avatarUrl,
    String? dmChannelId,
  }) {
    return BotProfile(
      id: id,
      name: name ?? this.name,
      avatar: avatar ?? this.avatar,
      description: description ?? this.description,
      roleTag: roleTag,
      section: section,
      pinned: pinned ?? this.pinned,
      working: working ?? this.working,
      model: model ?? this.model,
      memoryCount: memoryCount,
      libraryCount: libraryCount,
      privateToOwner: privateToOwner,
      avatarUrl: avatarUrl ?? this.avatarUrl,
      dmChannelId: dmChannelId ?? this.dmChannelId,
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
    String? avatarUrl,
    String? sectionId,
    bool? hiddenFromSidebar,
  }) {
    return ConversationSummary(
      id: id,
      title: title,
      botIds: botIds,
      lastMessage: lastMessage ?? this.lastMessage,
      timeLabel: timeLabel,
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
  const OutcomeStats({required this.needsMe, required this.inProgress, required this.dueThisWeek, required this.doneThisWeek});

  final int needsMe;
  final int inProgress;
  final int dueThisWeek;
  final int doneThisWeek;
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

@immutable
class LibraryEntry {
  const LibraryEntry({
    required this.id,
    required this.title,
    required this.kind,
    required this.meta,
    this.botId,
    this.pinned = false,
    this.linkedGoals = 0,
    this.preview,
    this.previewAsset,
    this.documentAsset,
    this.fileExtension,
    this.sizeLabel,
  });

  final String id;
  final LocalizedText title;
  final LibraryKind kind;
  final LocalizedText meta;
  final String? botId;
  final bool pinned;
  final int linkedGoals;

  /// Short text preview (notes, contracts, JSON samples).
  final LocalizedText? preview;

  /// Authenticated image or UTF-8 file suitable for a small inline preview.
  final ({String cacheKey, String apiPath})? previewAsset;

  /// Full file fetched only when the document viewer opens.
  final ({String cacheKey, String apiPath})? documentAsset;
  final String? fileExtension;
  final String? sizeLabel;

  LibraryEntry copyWith({bool? pinned}) => LibraryEntry(
        id: id,
        title: title,
        kind: kind,
        meta: meta,
        botId: botId,
        pinned: pinned ?? this.pinned,
        linkedGoals: linkedGoals,
        preview: preview,
        previewAsset: previewAsset,
        documentAsset: documentAsset,
        fileExtension: fileExtension,
        sizeLabel: sizeLabel,
      );
}

@immutable
class OnlineMarketplaceApp {
  const OnlineMarketplaceApp({required this.id, required this.name, this.installed = false});

  final String id;
  final LocalizedText name;
  final bool installed;

  OnlineMarketplaceApp copyWith({bool? installed}) =>
      OnlineMarketplaceApp(id: id, name: name, installed: installed ?? this.installed);
}

@immutable
class PluginSourceSummary {
  const PluginSourceSummary({required this.id, required this.name, required this.url, required this.enabled});

  final String id;
  final String name;
  final String url;
  final bool enabled;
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

  PluginItem copyWith({PluginConnectionState? state, int? accounts}) => PluginItem(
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
      );
}

@immutable
class RoutineItem {
  const RoutineItem({
    required this.id,
    required this.botId,
    required this.title,
    required this.schedule,
    this.nextRun,
    this.enabled = true,
  });

  final String id;
  final String botId;
  final LocalizedText title;
  final LocalizedText schedule;
  final LocalizedText? nextRun;
  final bool enabled;

  RoutineItem copyWith({bool? enabled}) =>
      RoutineItem(id: id, botId: botId, title: title, schedule: schedule, nextRun: nextRun, enabled: enabled ?? this.enabled);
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
  });

  final String id;
  final String botId;
  final LocalizedText title;
  final LocalizedText detail;
  final int? step;
  final int? totalSteps;
  final bool queued;
  final bool collaboration;

  double? get progress {
    final current = step;
    final total = totalSteps;
    if (queued || current == null || total == null || total <= 0 || current < 0 || current > total) return null;
    return current / total;
  }
}

@immutable
class ModelProviderSummary {
  const ModelProviderSummary({required this.id, required this.name, required this.detail, this.warning = false, this.local = false});

  final String id;
  final String name;
  final LocalizedText detail;
  final bool warning;
  final bool local;
}

/// Personal token usage (enterprise read-only view). Null fields render as
/// "未知 / Unknown", never as 0.
@immutable
class TokenUsageSummary {
  const TokenUsageSummary({
    required this.monthTotal,
    required this.dailyTotals,
    this.today,
    this.thisWeek,
    this.lastMonth,
  });

  final int? monthTotal;
  final List<int> dailyTotals;
  final int? today;
  final int? thisWeek;
  final int? lastMonth;
}

@immutable
class AppSettingsValues {
  const AppSettingsValues({
    this.timeZoneId = 'Asia/Shanghai',
    this.timeZoneLabel = const LocalizedText('上海', 'Shanghai'),
    this.defaultModel = 'Claude Sonnet 5.5',
    this.quickModel = 'Claude Haiku 5.5',
    this.imageGenerationEnabled = true,
    this.webSearchProviders = 3,
    this.tokenThisMonthLabel = '4.2M',
    this.serverVersion = '0.1.0-beta.2',
    this.serverUpdateVersion = null,
    this.updateChannel = 'stable',
    this.appVersion = '0.1.0-beta.2 (68)',
    this.botNotifications = true,
    this.streamReplies = true,
    this.networkSharing = true,
    this.outboxPending = 2,
    this.installedPlugins = 12,
  });

  /// Clean empty settings used on fresh install / live backend before server sync.
  const AppSettingsValues.empty()
      : timeZoneId = '',
        timeZoneLabel = const LocalizedText('未设置', 'Not set'),
        defaultModel = '—',
        quickModel = '—',
        imageGenerationEnabled = false,
        webSearchProviders = 0,
        tokenThisMonthLabel = '—',
        serverVersion = '—',
        serverUpdateVersion = null,
        updateChannel = 'stable',
        appVersion = '0.1.0-beta.2 (68)',
        botNotifications = true,
        streamReplies = true,
        networkSharing = false,
        outboxPending = 0,
        installedPlugins = 0;

  final String timeZoneId;
  final LocalizedText timeZoneLabel;
  final String defaultModel;
  final String quickModel;
  final bool imageGenerationEnabled;
  final int webSearchProviders;
  final String tokenThisMonthLabel;
  final String serverVersion;
  final String? serverUpdateVersion;
  final String updateChannel;
  final String appVersion;
  final bool botNotifications;
  final bool streamReplies;
  final bool networkSharing;
  final int outboxPending;
  final int installedPlugins;

  AppSettingsValues copyWith({
    String? timeZoneId,
    LocalizedText? timeZoneLabel,
    String? defaultModel,
    String? quickModel,
    bool? imageGenerationEnabled,
    int? webSearchProviders,
    String? tokenThisMonthLabel,
    String? serverVersion,
    String? serverUpdateVersion,
    String? updateChannel,
    bool clearServerUpdateVersion = false,
    bool? botNotifications,
    bool? streamReplies,
    bool? networkSharing,
    int? outboxPending,
    int? installedPlugins,
  }) {
    return AppSettingsValues(
      timeZoneId: timeZoneId ?? this.timeZoneId,
      timeZoneLabel: timeZoneLabel ?? this.timeZoneLabel,
      defaultModel: defaultModel ?? this.defaultModel,
      quickModel: quickModel ?? this.quickModel,
      imageGenerationEnabled: imageGenerationEnabled ?? this.imageGenerationEnabled,
      webSearchProviders: webSearchProviders ?? this.webSearchProviders,
      tokenThisMonthLabel: tokenThisMonthLabel ?? this.tokenThisMonthLabel,
      serverVersion: serverVersion ?? this.serverVersion,
      serverUpdateVersion: clearServerUpdateVersion ? null : (serverUpdateVersion ?? this.serverUpdateVersion),
      updateChannel: updateChannel ?? this.updateChannel,
      appVersion: appVersion,
      botNotifications: botNotifications ?? this.botNotifications,
      streamReplies: streamReplies ?? this.streamReplies,
      networkSharing: networkSharing ?? this.networkSharing,
      outboxPending: outboxPending ?? this.outboxPending,
      installedPlugins: installedPlugins ?? this.installedPlugins,
    );
  }
}
