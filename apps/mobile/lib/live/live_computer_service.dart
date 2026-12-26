import 'dart:convert';
import 'dart:io';

import 'package:flutter/foundation.dart';

import '../bridge/api.dart' as ffi;
import '../state/app_state.dart';

@immutable
class ComputerScreenStatus {
  const ComputerScreenStatus({
    required this.botId,
    required this.state,
    this.width = 1280,
    this.height = 800,
    this.display,
    this.humanTakeover = false,
    this.agentInputPaused = false,
    this.controlId,
    this.controlGeneration = 0,
    this.apps = const <String>[],
  });

  final String botId;
  final String state;
  final int width;
  final int height;
  final int? display;
  final bool humanTakeover;
  final bool agentInputPaused;
  final String? controlId;
  final int controlGeneration;
  final List<String> apps;

  bool get isReady => state == 'ready';
}

@immutable
class VncTicketInfo {
  const VncTicketInfo({
    required this.path,
    required this.protocols,
    required this.expiresInMs,
  });

  final String path;
  final List<String> protocols;
  final int expiresInMs;

  /// Builds the WebSocket URL for VNC upgrade. Strictly contains ZERO session
  /// tokens or VNC passwords in the URL or query string (`Spec 014` §7.3).
  String buildWsUrl(String serverHttpUrl) {
    final base = Uri.parse(serverHttpUrl.trim());
    final wsScheme = base.scheme == 'https' ? 'wss' : 'ws';
    final cleanPath = path.startsWith('/') ? path : '/$path';
    return Uri(
      scheme: wsScheme,
      host: base.host,
      port: base.hasPort ? base.port : null,
      path: cleanPath,
    ).toString();
  }
}

/// Real-server gateway for Spec 007 / Spec 014.1.1 Cloud Computer Screen
/// observation, one-time VNC ticket issuance, generation-fenced takeover
/// control, pause/resume, clipboard, and X11 actions.
class LiveComputerGateway {
  LiveComputerGateway({required this.controller});

  final AppController controller;

  Future<ComputerScreenStatus> getScreenStatus(String botId) async {
    final raw = await ffi.apiRequest(method: 'GET', apiPath: '/api/v0/bots/$botId/screen');
    return parseScreenStatus(botId, raw);
  }

  Future<Uint8List?> fetchFrame(String botId) async {
    try {
      final bytes = await ffi.apiGetBytes(apiPath: '/api/v0/bots/$botId/screen/frame');
      return bytes.isEmpty ? null : Uint8List.fromList(bytes);
    } catch (_) {
      return null;
    }
  }

  /// Requests a single-use VNC ticket (`POST /api/v0/bots/{botId}/screen/vnc-ticket`).
  /// Password is never returned in URLs or logged.
  Future<VncTicketInfo> requestVncTicket(
    String botId, {
    String? controlId,
    int? generation,
  }) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/$botId/screen/vnc-ticket',
      bodyJson: jsonEncode(<String, Object?>{
        if (controlId != null && controlId.isNotEmpty) 'controlId': controlId,
        if (generation != null) 'generation': generation,
      }),
    );
    final map = jsonDecode(raw) as Map<String, dynamic>;
    final protocols = (map['protocols'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
    return VncTicketInfo(
      path: (map['path'] ?? '/api/v0/bots/$botId/screen/vnc').toString(),
      protocols: protocols,
      expiresInMs: (map['expiresInMs'] as num?)?.toInt() ?? 30000,
    );
  }

  /// Opens a VNC WebSocket using the single-use `Sec-WebSocket-Protocol` ticket
  /// subprotocol (zero credentials in URL query string).
  Future<WebSocket> connectVncSocket(VncTicketInfo ticket) {
    final wsUrl = ticket.buildWsUrl(controller.serverUrl);
    return WebSocket.connect(wsUrl, protocols: ticket.protocols);
  }

  /// Acquires or releases exclusive human takeover lease (`POST /api/v0/bots/{botId}/screen/takeover`).
  Future<ComputerScreenStatus> setTakeover(
    String botId, {
    required bool active,
    required String controlId,
    String? controllerName,
  }) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/$botId/screen/takeover',
      bodyJson: jsonEncode(<String, Object?>{
        'active': active,
        'controlId': controlId,
        if (controllerName != null && controllerName.isNotEmpty) 'controllerName': controllerName,
      }),
    );
    return parseScreenStatus(botId, raw);
  }

  /// Pauses or resumes bot input (`POST /api/v0/bots/{botId}/screen/pause`).
  Future<ComputerScreenStatus> setPaused(String botId, {required bool paused}) async {
    final raw = await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/$botId/screen/pause',
      bodyJson: jsonEncode(<String, Object?>{'paused': paused}),
    );
    return parseScreenStatus(botId, raw);
  }

  /// Dispatches a generation-fenced screen action (`POST /api/v0/bots/{botId}/screen/actions`).
  Future<void> sendAction(
    String botId, {
    required String action,
    required String controlId,
    required int generation,
    int? x,
    int? y,
    String? button,
    String? text,
    String? key,
    String? app,
  }) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/$botId/screen/actions',
      bodyJson: jsonEncode(<String, Object?>{
        'action': action,
        'controlId': controlId,
        'generation': generation,
        if (x != null) 'x': x,
        if (y != null) 'y': y,
        if (button != null) 'button': button,
        if (text != null) 'text': text,
        if (key != null) 'key': key,
        if (app != null) 'app': app,
      }),
    );
  }

  Future<void> writeClipboard(String botId, String text) async {
    await ffi.apiRequest(
      method: 'POST',
      apiPath: '/api/v0/bots/$botId/screen/clipboard',
      bodyJson: jsonEncode(<String, Object?>{
        'operation': 'paste',
        'text': text,
      }),
    );
  }

  @visibleForTesting
  static ComputerScreenStatus parseScreenStatus(String botId, String rawJson) {
    final map = jsonDecode(rawJson) as Map<String, dynamic>;
    final ctrl = map['controlSession'] is Map
        ? Map<String, dynamic>.from(map['controlSession'] as Map)
        : const <String, dynamic>{};
    final controlId = (ctrl['controlId'] ?? map['controlId'])?.toString();
    final gen = (ctrl['generation'] as num?)?.toInt() ?? (map['controlGeneration'] as num?)?.toInt() ?? 0;
    return ComputerScreenStatus(
      botId: (map['botId'] ?? botId).toString(),
      state: (map['state'] ?? 'unavailable').toString().toLowerCase(),
      width: (map['width'] as num?)?.toInt() ?? 1280,
      height: (map['height'] as num?)?.toInt() ?? 800,
      display: (map['display'] as num?)?.toInt(),
      humanTakeover: map['humanTakeover'] == true || (controlId != null && controlId.isNotEmpty),
      agentInputPaused: map['agentInputPaused'] == true,
      controlId: controlId,
      controlGeneration: gen,
      apps: (map['apps'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList(),
    );
  }
}
